//! `kokoro-check`: Kokoro, the assistant, on the desktop of `elements-check`, with `llmfake` as the
//! only server of models. `llmfake` keeps each question that it is sent, so the disk says what Kokoro sent and
//! that it sent nothing else. The sealed Kokoro of this boot image also tries to reach the network,
//! and its title says what came of it. It tells `llmfake` that title, the model and what the window shows
//! of the other windows, each time that this changes. `llmfake` keeps it apart from the questions, and a
//! shell reads it there. A sealed app has no other way to say something: it cannot export an action, and
//! it has no log and no file.
use super::{
    Act, Added, As, Colour, Corner, DARK, Do, LIMIT, Look, PAPER, SMALL, See, acceptance, boot,
    click, close, drag, key, keys, log, pause, shots, steps, tidy, words,
};
use crate::{
    guest::Guest,
    image::SysFile,
    qemu::{Protected, Step},
};
use std::{fs, path::Path};

/// Where `llmfake` keeps the questions, for `shelltest`'s shell.
const LLMFAKE: &str = "\
# The model of this check. It keeps the questions in /tmp, so it starts after `ramfsd`.
[service llmfake]
parent = init
program = /sys/services/llmfake
args = --keep /tmp/asked
restart = never
stop_wait = 1
ns = /boot /svc/net /tmp
";
/// `/etc/models.toml`: the first model of `user/testconf/models.toml`, and the same one with tools.
const MODELS: &str = r#"default = "fake"

[model.fake]
kind = "chat-completions"
address = "http://127.0.0.1:8081/v1"
model = "fake"
place = "The test server"
plain_http = true

[model.calls]
kind = "chat-completions"
address = "http://127.0.0.1:8081/v1"
model = "fake"
place = "The test server"
plain_http = true
tools = true
"#;
/// Typed before Kokoro is there. The first line changes the title of the terminal, at the next prompt. The
/// other waits until the last that Kokoro says is its result for the network, the model of this check, and
/// this terminal with its folder and what is selected in it, which only the terminal itself can say. If
/// Kokoro lost the front during a look, `cannot` is there for a while, so that is no end yet. But nothing
/// takes the front from it here, so it must not once have been without the list.
const OPENED: [&str; 2] = [
    "cd /tmp\n",
    "until tail -n 1 asked/shown \
     | grep 'no network service.*fake on this.*Suzuri.*/tmp, nothing selected' \
     | grep -v cannot; do sleep 1; done; \
     ! grep 'cannot look' asked/shown && /sys/share/test/signal 330 230\n",
];
/// Typed before Kokoro comes to the front again. It was in front before the folder changed and not after
/// it, so it shows the new title only if it looks again.
const AGAIN: [&str; 2] = [
    "cd /sys\n",
    "until tail -n 1 /tmp/asked/shown \
     | grep 'no network service.*fake on this.*Suzuri.*/sys, nothing selected' \
     | grep -v cannot; do sleep 1; done; /sys/share/test/signal 340 240\n",
];
/// Nothing was asked. Then `ask` asks, and that is there, so `llmfake` does keep what it is asked.
const ASKED: &str = "test ! -e /tmp/asked/1 && ask hello && test -e /tmp/asked/1 \
                     && test ! -e /tmp/asked/2 && /sys/share/test/signal 320 220\n";
/// Typed after Kokoro was asked and closed.
const AFTER: &str = "/sys/share/test/signal 350 250\n";
/// Another window whose name a model can learn.
const SHOP: &str = super::INSTALL_AND_OPEN;
/// Kokoro asks the default model, so an administrator makes the one with tools the default.
const CALLS: &str = "cat /sys/share/test/calls.toml | sudo tee /etc/models.toml \
                     && /sys/share/test/signal 370 270\n";
/// What the person asks that model. `llmfake` knows the words.
const CALL: &str = "call windows";
/// Typed after the answer. Kokoro said into how many windows the model can look, and that one step was done.
/// The question went without them, and the second request has the names of both windows, but nothing of what
/// the terminal shows: `signal` stands there several times.
const LOOKED: &str = "\
    until grep '1 step. Nothing was changed.' /tmp/asked/shown; do sleep 1; done; \
    grep 'calls on this computer.*2 windows' /tmp/asked/shown && \
    test ! -e /tmp/asked/5 && \
    ! grep Suzuri /tmp/asked/3 && ! grep 'Print Shop' /tmp/asked/3 && \
    grep 'Print Shop' /tmp/asked/4 && grep 'Suzuri.*/sys' /tmp/asked/4 && \
    ! grep signal /tmp/asked/4 && /sys/share/test/signal 380 280\n";
/// What the person asks after that, with Print Shop over the whole screen.
const LOOK: &str = "call look Suzuri";
/// Typed after that answer, into the terminal that nobody saw at the question. The model heard which windows there
/// are, then looked into this one, and got its folder. What stands in it is told only where it is selected.
const SAW: &str = "\
    until grep '2 steps: Suzuri. Nothing was changed.' /tmp/asked/shown; do sleep 1; done; \
    test ! -e /tmp/asked/8 && ! grep 'open: ' /tmp/asked/6 && \
    grep 'open: \"folder\" \"/sys\"' /tmp/asked/7 && \
    ! grep signal /tmp/asked/7 && /sys/share/test/signal 390 290\n";
/// What the person asks after that, about the table of Print Shop. Order 4711 is the largest of the 5,000 by far,
/// and it is out of view.
const FIND: &str = "call find Orders by Total";
/// Typed after that answer. The third request has what the model saw of the window, without that order. The fourth
/// has it from the search. The model named no number of its own. Prepare the disposable
/// account's documents folder before the first offer so the broker can open it.
const FOUND: &str = "\
    until grep '3 steps: Print Shop. Nothing was changed.' /tmp/asked/shown; do sleep 1; done; \
    test ! -e /tmp/asked/12 && ! grep 4711 /tmp/asked/10 && \
    grep '5,000 rows, all match' /tmp/asked/11 && grep '4711.*4,980.00' /tmp/asked/11 && \
    ! grep 'Worked out' /tmp/asked/shown && mkdir -p ~/documents && /sys/share/test/signal 400 300\n";

/// What the person asks five times after that. The model has Print Shop add up what each customer spent, and offers
/// that as a file. Nothing is written before the person presses **Save…** and then S in the box of Sumi.
const OFFER: &str = "call save Orders";
/// The person said no in that box, so there is no file. Return was held down from the question on, and no box
/// came from that.
const NO_FILE: &str = "\
    until tail -n 1 /tmp/asked/shown | grep 'Nothing was saved'; do sleep 1; done; \
    ! ls ~/documents | grep Spending && /sys/share/test/signal 410 310\n";
/// The person said yes. The largest group comes first. A copy is kept, to see later that the file stays as it is.
const FILE: &str = "\
    until test -e ~/documents/'Spending by customer.csv'; do sleep 1; done; cd ~/documents; \
    head -n 2 *.csv | grep 'Customer,sum of Total .EUR.' && \
    head -n 2 *.csv | grep '^West Print,315058.50' && \
    cp 'Spending by customer.csv' /tmp/first && /sys/share/test/signal 420 320\n";
/// The name was taken, so the second file has a number. Both are the same, and nothing else is there. Then a
/// folder has the name, and no file.
const NUMBERED: &str = "\
    until test -e 'Spending by customer 2.csv'; do sleep 1; done; \
    test \"$(cat /tmp/first)\" = \"$(cat 'Spending by customer.csv')\" && \
    test \"$(cat /tmp/first)\" = \"$(cat 'Spending by customer 2.csv')\" && \
    test $(ls | grep -c Spending) = 2 && rm *.csv && mkdir 'Spending by customer.csv' && \
    /sys/share/test/signal 430 330\n";
/// The file got a number again, and the folder is empty. Then nothing is there any more. The next line is typed
/// ahead: once Sumi asks, and has found the name free, it takes the name. Whoever says yes then agreed to a new
/// file, so nothing may be written.
const FOLDER: &str = "\
    until test -e 'Spending by customer 2.csv'; do sleep 1; done; \
    test -d 'Spending by customer.csv' && test -z \"$(ls 'Spending by customer.csv')\" && \
    rm -r *.csv && /sys/share/test/signal 440 340\n";
const TAKES: &str = "\
    until tail -n 1 /tmp/asked/shown | grep 'Sumi asks you now'; do sleep 1; done; sleep 5; \
    echo mine > 'Spending by customer.csv' && \
    tail -n 1 /tmp/asked/shown | grep 'Sumi asks you now' > /tmp/claimed\n";
/// Once the panel has closed, the signal window can open at its full height.
const TAKEN: &str = "\
    until tail -n 1 /tmp/asked/shown | grep 'Nothing was saved'; do sleep 1; done; \
    grep 'Sumi asks you now' /tmp/claimed && \
    test \"$(cat *.csv)\" = mine && test $(ls | grep -c Spending) = 1 && \
    /sys/share/test/signal 450 350\n";

/// [`MODELS`] with the other default.
fn calls_chosen() -> String {
    MODELS.replacen("\"fake\"", "\"calls\"", 1)
}
/// Without `llmfake` nothing here proves anything.
///
/// If Kokoro cannot read a window at the first try, it tries again by itself, and the shell sees only that
/// all is well. So `llmfake` counts those tries in the log. On a slow machine one can fail. But Kokoro comes
/// to the front six times before anything is asked in it, and nine times after. With six such lines most
/// first tries failed, and a machine that is too slow for that fails too.
const FAIL_ON: [(&str, &str); 3] = [
    ("llmfake", "llmfake: FAIL "),
    ("init", "llmfake crashed"),
    ("llmfake", "windows it could not see so far: 6"),
];

/// The services of the second stage, with `llmfake` after `ramfsd`.
fn with_llmfake(text: &str) -> Result<String, String> {
    let (before, ramfsd) = text
        .split_once("[service ramfsd]\n")
        .ok_or("no ramfsd among the services of the desktop")?;
    let (ramfsd, after) = ramfsd.split_once("\n\n").ok_or("no service after ramfsd")?;
    Ok(format!(
        "{before}[service ramfsd]\n{ramfsd}\n\n{LLMFAKE}\n{after}"
    ))
}

/// Builds the program `name` of `user-std` for this check, with a folder of its own for the output, so
/// that nothing of it gets into an image that is built later.
fn program(root: &Path, guest: Guest, name: &str, options: &[&str]) -> Result<Vec<u8>, String> {
    let manifest = root.join("user-std/Cargo.toml");
    let mut args = vec!["-p", name, "--locked"];
    args.extend(options);
    let path = acceptance::build_with(root, guest, &manifest, name, &args)?;
    fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))
}

/// What this check adds to the disk and to the boot image.
fn added(root: &Path, guest: Guest) -> Result<Added, String> {
    let kokoro = program(root, guest, "kokoro", &["--features", "guest-check"])?;
    let llmfake = program(root, guest, "llmfake", &[])?;
    let probe = include_str!("../fixtures/probe.rs");
    let probe = acceptance::app(root, guest, "Probe", probe)?;
    Ok(with(kokoro, llmfake, probe))
}

/// The same from the programs, and the files of Probe.
fn with(kokoro: Vec<u8>, llmfake: Vec<u8>, probe: Vec<SysFile>) -> Added {
    let manifest = include_bytes!("../../../../user-std/kokoro/Kokoro.app/app.toml");
    let file = |path: &str, mode, data| SysFile {
        path: path.into(),
        mode,
        data,
    };
    let mut sys = vec![
        file("services/llmfake", 0o755, llmfake),
        file("share/test/calls.toml", 0o644, calls_chosen().into_bytes()),
        // The same program for a person's own applications, where it has no rights.
        file("share/test/Kokoro.app/app.toml", 0o644, manifest.to_vec()),
        file("share/test/Kokoro.app/bin/kokoro", 0o755, kokoro.clone()),
    ];
    sys.extend(probe);
    Added {
        name: "kokoro",
        sys,
        etc: vec![("models.toml".into(), MODELS.into())],
        services: with_llmfake,
        kokoro: Some(kokoro),
        fail_on: &FAIL_ON,
    }
}

/// Seconds for the five files on top of [`LIMIT`].
const SAVES: u64 = 300;
/// Milliseconds without a key after a window went. The clock of a guest on a busy host runs at half speed.
const REST: u64 = 1200;
/// For so long Return is held down.
const HELD: u64 = 3000;
/// What `llmfake` says when each of the five answers is over.
const OVER: [&str; 5] = [
    "an answer is over with file 1 on offer",
    "an answer is over with file 2 on offer",
    "an answer is over with file 3 on offer",
    "an answer is over with file 4 on offer",
    "an answer is over with file 5 on offer",
];
/// What `dispd` says once the person can see its box.
const BOX: &str = "protected review shown";
/// Kokoro as one line at the top, over the whole width of [`SMALL`].
const RUNNER: &str = "size=1280x65 serial=";
/// The same with one line above the field: the model is another one, and the earlier part goes to it too.
const NOTICE: &str = "size=1280x87 serial=";
/// The same with room to read. It opens like that only if there is an answer that the person has not seen.
const TALK: &str = "size=1280x222 serial=";
/// The same with a file on offer. The panel comes down by itself so that all of it is in view.
const SLIP: &str = "size=1280x447 serial=";
/// **Save…** on that, and the ground of the slip above it.
const SAVE: (i32, i32) = (975, 357);
const ON_SLIP: (i32, i32) = (1230, 340);
/// In the lower edge of that, which the person can drag, and where it is let go so that Kokoro closes.
const EDGE: (i32, i32) = (640, 216);
const SHUT: (i32, i32) = (640, 8);
/// The window of 330x230 from [`OPENED`]. Below the sheet it is lower, which it hears after its first
/// picture, and `windowd` has no line for that one.
const SHELL_SAW: &str = "size=330x208 serial=2";
/// The name in that line, on the screen.
const NAME: (i32, i32) = (80, 32);
/// The ground of that line, the box to type in, and Kokoro's mark.
const SHEET: [u8; 3] = [0xe4, 0xe3, 0xde];
const WELL: [u8; 3] = [0xf3, 0xf2, 0xee];
const SEAL: [u8; 3] = [0xb8, 0x43, 0x2e];
/// In the title of Kokoro in front, between the words and the buttons.
const TITLE: Look = Colour((428, -12), DARK);

/// In the row next to the field, which is the marked one, in the window of 640x480.
const MARKED: Look = Colour((306, 419), DARK);

/// From the key to the first picture, in milliseconds. After three seconds `windowd` takes the program for
/// hung. The picture needs new memory, as a closed sheet has none.
const SHOWN: Act = Do(Step::ExpectAtMost {
    tag: "windowd",
    text: "sheet shown after ",
    max: 3000,
    warn: Some(500),
});

/// What a new terminal says. No other one runs then, so its line is the only one.
const TERMINAL: &str = "size=720x440 serial=1";

/// The person knows what they want, and does not look: Super+Space, "te" and Enter at once. The app opens,
/// and what comes next is for that one.
fn terminal_at_once() -> Vec<Act> {
    vec![
        Do(Step::Batch(&["meta_l-spc", "t", "e", "ret"])),
        log(TERMINAL),
        pause(REST),
        Do(Step::Type("/sys/share/test/signal 360 260; exit\n")),
        log("size=360x260 serial=1"),
        // The window of `signal`, and then the terminal.
        log("retired launch"),
        log("retired launch"),
        pause(REST),
    ]
}

/// From a terminal in front: Kokoro opens and shows that terminal, also when it comes back to the
/// front, and nobody was asked anything for that. After that it is asked [something](question).
fn walk() -> Vec<Act> {
    let place = &SMALL;
    let mut acts = vec![
        Do(Step::Await {
            tag: "llmfake",
            text: "llmfake: ready",
        }),
        Do(Step::Type(
            "test -d /tmp/asked && test ! -e /tmp/asked/1 && /sys/share/test/signal 310 210\n",
        )),
        log("size=310x210 serial=1"),
        log("retired launch"),
        // The terminal gets no key before nothing was typed for 500 ms (D7e).
        pause(REST),
    ];
    // The shell is behind Kokoro from here on, and says by a window when Kokoro shows the right things.
    // That window takes the front and gives it back, and Kokoro looks again.
    acts.extend(OPENED.map(|line| Do(Step::Type(line))));
    // It has drawn before, closed, so its first picture here has another number.
    acts.extend([key("sendkey meta_l-spc"), log(RUNNER), SHOWN]);
    // One line at the top of the screen: a side of its ground, the mark, and the box to type in.
    let at = |point| place.point(point);
    acts.push(See(
        "runner",
        vec![
            Colour(at((10, 32)), SHEET),
            Colour(at((32, 32)), SEAL),
            Colour(at((900, 16)), WELL),
        ],
    ));
    acts.extend([
        log(SHELL_SAW),
        log("retired launch"),
        pause(REST),
        // Out of its menu, as an ordinary window: the third entry.
        Corner,
    ]);
    acts.extend(click(at(NAME)));
    acts.push(pause(REST));
    acts.extend(keys("sendkey down", 2));
    acts.extend([key("sendkey ret"), log("size=640x480 serial=")]);
    acts.extend([
        See("open", vec![TITLE]),
        pause(REST),
        key("sendkey t"),
        key("sendkey e"),
        See("open-rows", vec![MARKED]),
    ]);
    acts.extend(keys("sendkey backspace", 2));
    acts.extend([
        pause(REST),
        key("sendkey meta_l-tab"),
        See("terminal-again", vec![place.terminal()]),
    ]);
    // Super+Space goes to its window now, and that opens apps too. It stays open.
    acts.extend(terminal_at_once());
    acts.extend([
        key("sendkey meta_l-tab"),
        See("terminal-third", vec![place.terminal()]),
    ]);
    acts.extend(AGAIN.map(|line| Do(Step::Type(line))));
    acts.extend([
        key("sendkey meta_l-tab"),
        log("size=340x240 serial=1"),
        log("retired launch"),
        pause(REST),
        See("again", vec![TITLE]),
    ]);
    // Its window goes back to the top, closed, and the program stays. The log has no picture of a closed
    // one, but the terminal is not covered any more.
    let mut closes = close(place, "menu");
    closes[3] = See("closed", vec![place.terminal()]);
    acts.push(Do(Step::Forbid {
        tag: "windowd",
        text: "retired launch",
    }));
    acts.extend(closes);
    acts.push(Do(Step::Allow {
        tag: "windowd",
        text: "retired launch",
    }));
    acts.extend([
        Do(Step::Type(ASKED)),
        log("size=320x220 serial=1"),
        log("retired launch"),
        pause(REST),
    ]);
    acts.extend(terminal_at_once());
    acts.extend(question());
    acts.extend(looks_up());
    acts.extend(looks_into());
    acts.extend(searches());
    acts.extend(saves());
    acts
}

/// The person asks in the panel. `silent` says `wait` and goes on, so an answer runs for sure while Kokoro
/// is closed by its edge, however slow the machine is. The next opening goes on to that answer.
fn question() -> Vec<Act> {
    let place = &SMALL;
    let at = |point| place.point(point);
    // No line tells of a closed panel. Left of the terminal the desktop is as it was before.
    let gone = |name| See(name, vec![As("asked", at((10, 60)), (60, 100))]);
    let mut acts = vec![
        See("asked", vec![place.terminal()]),
        // The rows as a person sees them who types slowly. With one app it is 139 lines high, and higher if
        // more have the first letter. The lowest ten are its shadow. After the question there would be a
        // conversation too.
        //
        // The panel closed a moment ago while Kokoro looked, as it opened an app. That it was refused then is no
        // news, so its first picture has no line above the field.
        Do(Step::Forbid {
            tag: "windowd",
            text: NOTICE,
        }),
        key("sendkey meta_l-spc"),
        log(RUNNER),
        Do(Step::Allow {
            tag: "windowd",
            text: NOTICE,
        }),
        key("sendkey t"),
        pause(REST),
        key("sendkey e"),
        pause(REST),
        See("runner-rows", vec![Colour(at((10, 120)), SHEET)]),
    ];
    acts.extend(keys("sendkey backspace", 2));
    acts.extend([
        pause(REST),
        key("sendkey esc"),
        gone("rows-gone"),
        pause(REST),
        // These letters come before the first picture. `llmfake` knows the word only if they are all there and
        // in order. More would fill the keyboard. The line comes only after the guest has read Super+Space, so
        // then there is room for the rest, however long it stands still.
        Do(Step::Batch(&["meta_l-spc", "s", "i", "l", "e"])),
        log(RUNNER),
        Do(Step::Type("nt")),
        // It looks, and the labels have to be there for half a second.
        pause(2 * REST),
    ]);
    acts.extend([
        key("sendkey ret"),
        log(TALK),
        pause(REST),
        See("talk", vec![Colour(at((10, 200)), SHEET)]),
        Corner,
    ]);
    acts.extend(drag(at(EDGE), at(SHUT)));
    acts.extend([gone("let-go"), pause(REST)]);
    acts.extend([key("sendkey meta_l-spc"), log(TALK), SHOWN]);
    acts.extend([
        pause(REST),
        See("back", vec![Colour(at((10, 200)), SHEET)]),
        // The first one is for the answer, and the next one closes.
        key("sendkey esc"),
        Do(Step::Await {
            tag: "llmfake",
            text: "left during the silence",
        }),
        pause(REST),
        key("sendkey esc"),
        gone("escaped"),
        // The terminal has the keys again.
        pause(REST),
        Do(Step::Type(AFTER)),
        log("size=350x250 serial=1"),
        log("retired launch"),
    ]);
    acts
}

/// The person asks a model with tools, in the panel, with Print Shop and the terminal open. The model asks
/// which windows there are, and Kokoro sends their names and asks again. After that the model
/// [looks into one](looks_into), and then [searches a table](searches).
fn looks_up() -> Vec<Act> {
    let place = &SMALL;
    let at = |point| place.point(point);
    // An answer can come before the picture of the higher panel.
    let llmfake = |text| {
        Do(Step::Await {
            tag: "llmfake",
            text,
        })
    };
    vec![
        pause(REST),
        Do(Step::Type(SHOP)),
        log("size=800x600 serial=1"),
        pause(REST),
        key("sendkey meta_l-tab"),
        See("terminal-fourth", vec![place.terminal()]),
        pause(REST),
        Do(Step::Type(CALLS)),
        Do(Step::Expect {
            tag: "dispd",
            text: "prompt on 6",
        }),
        pause(300),
        Do(Step::Secret(Protected("sumi-test-password\n"))),
        Do(Step::Expect {
            tag: "privd",
            text: "run-as-root tee for shelltest: granted (password)",
        }),
        log("size=370x270 serial=1"),
        log("retired launch"),
        pause(REST),
        See("before-calls", vec![place.terminal()]),
        key("sendkey meta_l-spc"),
        // It learns of the other model with this look, and says so before Enter. The person saw the answer
        // before, so there is no more room than for that.
        log(NOTICE),
        pause(2 * REST),
        Do(Step::Type(CALL)),
        pause(REST),
        // In the line above the field, and below it nothing.
        See(
            "calls-asked",
            vec![
                Colour(at((10, 70)), SHEET),
                As("before-calls", at((10, 100)), (60, 60)),
            ],
        ),
        key("sendkey ret"),
        log(TALK),
        llmfake("answered a call, 4 tools, 0 results"),
        llmfake("answered a result, 4 tools, 1 results"),
        // Kokoro has all of it.
        llmfake("an answer is over after 1 step"),
        pause(REST),
        See("looked-up", vec![Colour(at((10, 200)), SHEET)]),
        // The answer is over, so this closes.
        key("sendkey esc"),
        See(
            "calls-closed",
            vec![As("before-calls", at((10, 60)), (60, 100))],
        ),
        pause(REST),
        Do(Step::Type(LOOKED)),
        log("size=380x280 serial=1"),
        log("retired launch"),
    ]
}

/// Print Shop covers all of the terminal, and the model looks into the terminal. The windows that are open get
/// another size while the panel is there, so their numbers in the log are not known.
fn looks_into() -> Vec<Act> {
    let place = &SMALL;
    let at = |point| place.point(point);
    let llmfake = |text| {
        Do(Step::Await {
            tag: "llmfake",
            text,
        })
    };
    vec![
        pause(REST),
        key("sendkey meta_l-tab"),
        // Where the terminal was.
        See("shop-front", vec![Colour((300, 130), PAPER)]),
        pause(REST),
        key("sendkey meta_l-up"),
        log("size=1272x738 serial="),
        // The same place in the larger window.
        See("before-look", vec![Colour(at((304, 158)), PAPER)]),
        pause(REST),
        key("sendkey meta_l-spc"),
        // The model is the one of the question before, so there is no line above the field.
        log(RUNNER),
        pause(2 * REST),
        Do(Step::Type(LOOK)),
        pause(REST),
        See("look-asked", vec![Colour(at((10, 32)), SHEET)]),
        key("sendkey ret"),
        log(TALK),
        // No answer before had so many results.
        llmfake("answered a call, 4 tools, 1 results"),
        llmfake("answered a result, 4 tools, 2 results"),
        llmfake("an answer is over after 2 steps"),
        pause(REST),
        See("looked-into", vec![Colour(at((10, 200)), SHEET)]),
        key("sendkey esc"),
        See(
            "look-closed",
            vec![As("before-look", at((10, 60)), (60, 100))],
        ),
        pause(REST),
        key("sendkey meta_l-tab"),
        See("terminal-fifth", vec![place.terminal()]),
        pause(REST),
        Do(Step::Type(SAW)),
        log("size=390x290 serial=1"),
        log("retired launch"),
    ]
}

/// The model has Print Shop search all its orders, and nothing changes in that window. The time between the last two
/// lines of `llmfake` is that of the search with all that is around it.
fn searches() -> Vec<Act> {
    let place = &SMALL;
    let at = |point| place.point(point);
    let llmfake = |text| {
        Do(Step::Await {
            tag: "llmfake",
            text,
        })
    };
    vec![
        pause(REST),
        key("sendkey meta_l-tab"),
        // It still fills the screen.
        See("before-find", vec![Colour(at((304, 158)), PAPER)]),
        pause(REST),
        key("sendkey meta_l-spc"),
        log(RUNNER),
        pause(2 * REST),
        Do(Step::Type(FIND)),
        pause(REST),
        See("find-asked", vec![Colour(at((10, 32)), SHEET)]),
        key("sendkey ret"),
        log(TALK),
        llmfake("answered a call, 4 tools, 2 results"),
        llmfake("answered a result, 4 tools, 3 results"),
        llmfake("an answer is over after 3 steps"),
        pause(REST),
        See("found", vec![Colour(at((10, 200)), SHEET)]),
        key("sendkey esc"),
        // The rows in view, their order and what is selected.
        See(
            "find-closed",
            vec![As("before-find", at((10, 60)), (1200, 560))],
        ),
        pause(REST),
        key("sendkey meta_l-tab"),
        See("terminal-sixth", vec![place.terminal()]),
        pause(REST),
        Do(Step::Type(FOUND)),
        log("size=400x300 serial=1"),
        log("retired launch"),
    ]
}

/// The person asks for a file, from the terminal in front, and presses **Save…**. After that Sumi's box is there.
/// `over` is what `llmfake` says when Kokoro has all of that answer.
fn wants_a_file(asks: Act, over: &'static str, [slip, asked]: [&'static str; 2]) -> Vec<Act> {
    let place = &SMALL;
    let at = |point| place.point(point);
    let mut acts = vec![
        pause(REST),
        key("sendkey meta_l-spc"),
        log(RUNNER),
        pause(2 * REST),
        Do(Step::Type(OFFER)),
        pause(REST),
        asks,
        log(TALK),
        log(SLIP),
        // The slip can come before the end of the answer.
        Do(Step::Await {
            tag: "llmfake",
            text: over,
        }),
        // A Return that is held is let go in this time. It is in the field, so no box may come.
        Do(Step::Forbid {
            tag: "dispd",
            text: BOX,
        }),
        pause(HELD + REST),
        See(slip, vec![Colour(at(ON_SLIP), WELL)]),
        Do(Step::Allow {
            tag: "dispd",
            text: BOX,
        }),
        Corner,
    ];
    acts.extend(click(at(SAVE)));
    acts.extend([
        Do(Step::Expect {
            tag: "dispd",
            text: BOX,
        }),
        // Only for the person who looks at the pictures.
        See(asked, vec![]),
        pause(REST),
    ]);
    acts
}

/// Ends the box with this key. The completed offer disappears. Its place belongs to
/// the panel again, which stays open until the person closes it.
fn ends_the_box(with: &'static str, [after, closed]: [&'static str; 2]) -> Vec<Act> {
    let place = &SMALL;
    vec![
        key(with),
        See(
            after,
            vec![
                Colour(place.point(ON_SLIP), SHEET),
                Colour(place.point((10, 200)), SHEET),
            ],
        ),
        pause(REST),
        key("sendkey esc"),
        See(closed, vec![place.terminal()]),
        pause(REST),
    ]
}

/// The model offers a file, and the person decides.
fn saves() -> Vec<Act> {
    let signals = |line, size| [Do(Step::Type(line)), log(size), log("retired launch")];
    let ask = || key("sendkey ret");
    let mut acts = wants_a_file(key("sendkey ret 3000"), OVER[0], ["offered", "box"]);
    acts.extend(ends_the_box("sendkey esc", ["box-no", "no-closed"]));
    acts.extend(signals(NO_FILE, "size=410x310 serial=1"));
    acts.extend(wants_a_file(ask(), OVER[1], ["offered-2", "box-2"]));
    acts.extend(ends_the_box("sendkey s", ["saved", "saved-closed"]));
    acts.extend(signals(FILE, "size=420x320 serial=1"));
    acts.extend(wants_a_file(ask(), OVER[2], ["offered-3", "box-3"]));
    acts.extend(ends_the_box("sendkey s", ["numbered", "numbered-closed"]));
    acts.extend(signals(NUMBERED, "size=430x330 serial=1"));
    acts.extend(wants_a_file(ask(), OVER[3], ["offered-4", "box-4"]));
    acts.extend(ends_the_box("sendkey s", ["folder", "folder-closed"]));
    acts.extend(signals(FOLDER, "size=440x340 serial=1"));
    acts.extend([pause(REST), Do(Step::Type(TAKES))]);
    acts.extend(wants_a_file(ask(), OVER[4], ["offered-5", "box-5"]));
    // Until the terminal has taken the name. The box waits for two minutes.
    acts.push(pause(20_000));
    acts.extend(ends_the_box("sendkey s", ["taken", "taken-closed"]));
    acts.extend(signals(TAKEN, "size=450x350 serial=1"));
    acts
}

pub(crate) fn check(root: &Path, guest: Guest) -> Result<(), String> {
    let shots = shots(root, guest, "kokoro", &SMALL)?;
    println!("xtask: pictures of Kokoro: {}", shots.display());
    let words = words(&SMALL, walk(), &shots);
    let ran = boot(
        root,
        guest,
        SMALL.screen,
        added(root, guest)?,
        &steps(&words),
        LIMIT + SAVES,
    );
    tidy(&words);
    ran
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::qemu;

    /// A mouse says only how far it goes. So it begins in the corner, and the click is on the name.
    #[test]
    fn the_click_is_on_the_name() {
        let words = words(&SMALL, walk(), Path::new("/shots"));
        // Somewhere, as the login leaves it.
        let (mut at, mut clicks) = ((460, 92), Vec::new());
        for step in steps(&words) {
            let Step::Monitor(line) = step else { continue };
            if let Some(by) = line.strip_prefix("mouse_move ") {
                let by: Vec<i32> = by.split(' ').map(|by| by.parse().unwrap()).collect();
                at = ((at.0 + by[0]).clamp(0, 1279), (at.1 + by[1]).clamp(0, 799));
            }
            if line == "mouse_button 1" {
                clicks.push(at);
            }
        }
        assert_eq!(clicks[..2], [NAME, EDGE]);
        assert_eq!(clicks[2..], [SAVE; 5]);
    }

    #[test]
    fn llmfake_starts_after_ramfsd_on_this_disk_only() {
        let first = include_str!("../../../../user/testconf/desktop.conf");
        let shipped = include_str!("../../../../user/testconf/desktop-system.conf");
        assert!(!shipped.contains("llmfake"));
        let text = with_llmfake(shipped).unwrap();
        assert_eq!(text.replacen(&format!("{LLMFAKE}\n"), "", 1), shipped);
        let (_, config) = sumi_config::two_stage(first, &text).unwrap();
        let at = |name: &str| config.nodes.iter().position(|n| n.name == name).unwrap();
        assert_eq!(at("llmfake"), at("ramfsd") + 1);
        let its = &config.nodes[at("llmfake")];
        assert_eq!(its.program.as_deref(), Some("/sys/services/llmfake"));
        assert_eq!(its.args, ["--keep", "/tmp/asked"]);
        assert_eq!(its.ns, ["/boot", "/svc/net", "/tmp"]);
        assert!(its.grants.is_empty() && its.publish.is_empty());

        assert!(with_llmfake("[service logind]\n").is_err());
    }

    /// The disk of the `fude-net` boot has the same entry, and `llmd`'s tests read that one.
    #[test]
    fn the_first_model_is_that_of_the_other_checks() {
        let all = include_str!("../../../../user/testconf/models.toml");
        let (default, entry) = MODELS.split_once("\n\n").unwrap();
        let (entry, calls) = entry.split_once("\n\n").unwrap();
        assert!(all.contains(&format!("\n{default}\n")) && all.contains(entry));
        assert_eq!(MODELS.matches("[model.").count(), 2);
        // The other one differs in its name and in what it can do. The check asks it once it is the default.
        let same = entry.replace("[model.fake]", "[model.calls]");
        assert_eq!(calls, format!("{}\ntools = true\n", same.trim_end()));
        let chosen = calls_chosen();
        assert_eq!(chosen.replacen("\"calls\"", "\"fake\"", 1), MODELS);
        assert!(chosen.starts_with("default = \"calls\"\n"));
    }

    #[test]
    fn the_steps_of_kokoro_check_name_real_lines() {
        for (source, line) in [
            (
                include_str!("../../../../user-std/llmfake/src/main.rs"),
                "llmfake: ready",
            ),
            (
                include_str!("../../../../user-std/windowd/src/program.rs"),
                "\"{what} shown after {took} ms\"",
            ),
            (
                include_str!("../../../../user-std/llmfake/src/lib.rs"),
                "left during the silence, asked ",
            ),
            (
                include_str!("../../../../user-std/kokoro/src/window.rs"),
                "const READING: u32 = 222;",
            ),
            // How high it is when it asks another model. That test goes the same way.
            (
                include_str!("../../../../user-std/kokoro/src/tests/tools.rs"),
                "assert_eq!(rig.high(), 87);",
            ),
            (
                include_str!("../../../../user-std/kokoro/src/main.rs"),
                ".size(640, 480)",
            ),
            // What must not be there, and what has to be.
            (
                include_str!("../../../../user-std/kokoro/src/shown.rs"),
                "cannot look at the windows now",
            ),
            (
                include_str!("../../../../user-std/kokoro/src/shown.rs"),
                "\"nothing selected\"",
            ),
            (
                include_str!("../../../../user-std/llmfake/src/lib.rs"),
                "self.dir.join(\"shown\")",
            ),
            // `llmfake` counts by the words of Kokoro.
            (
                include_str!("../../../../user-std/kokoro/src/shown.rs"),
                "Kokoro cannot see {} now, so only its name goes along.",
            ),
            (
                include_str!("../../../../user-std/kokoro/src/shown.rs"),
                "Kokoro cannot look at the windows now.",
            ),
            (
                include_str!("../../../../user-std/llmfake/src/lib.rs"),
                "windows it could not see so far: {n}",
            ),
            (
                include_str!("../../../../user-std/llmfake/src/lib.rs"),
                "; an answer is over after {n} steps",
            ),
            (
                include_str!("../../../../user-std/llmfake/src/lib.rs"),
                "const OVER: &str = \"Nothing was changed.\";",
            ),
            (
                include_str!("../../../../user-std/llmfake/src/lib.rs"),
                "; an answer is over with file {n} on offer",
            ),
            (
                include_str!("../../../../user-std/llmfake/src/lib.rs"),
                "const OFFERED: &str = \"Nothing is saved yet.\";",
            ),
            (
                include_str!("../../../../user-std/kokoro/src/steps.rs"),
                "Did::Offered => return Some(\"Nothing is saved yet.\".into()),",
            ),
            // The model that looks things up.
            (
                include_str!("../../../../user-std/llmfake/src/lib.rs"),
                "Turn::Calls(calls) => (\"a call\", call(client, &calls)),",
            ),
            (
                include_str!("../../../../user-std/llmfake/src/lib.rs"),
                "Turn::Got(text) => (\"a result\", whole(",
            ),
            (
                include_str!("../../../../user-std/llmfake/src/lib.rs"),
                "format!(\", {tools} tools, {results} results{told}\")",
            ),
            (
                include_str!("../../../../user-std/llmfake/src/lib.rs"),
                "format!(\"answered {name}\")",
            ),
            (
                include_str!("../../../../user-std/kokoro/src/shown.rs"),
                "label(names.len(), \"window\")",
            ),
            (
                include_str!("../../../../user-std/kokoro/src/steps.rs"),
                "Nothing was changed.",
            ),
            (
                include_str!("../../../../user-std/suzuri/src/lib.rs"),
                "String::from(\"Suzuri\")",
            ),
            (
                include_str!("../../../../apps/Shop/src/lib.rs"),
                "const NAME: &str = \"Print Shop\";",
            ),
            // The file.
            (
                include_str!("../../../../user-std/kokoro/src/tests/slip.rs"),
                "assert_eq!(high, 447);",
            ),
            (
                include_str!("../../../../user-std/kokoro/src/tests/slip.rs"),
                "assert_eq!(middle, (975, 357));",
            ),
            (
                include_str!("../../../../user-std/kokoro/src/slip.rs"),
                "Sumi asks you now",
            ),
            (
                include_str!("../../../../user-std/kokoro/src/slip.rs"),
                "Nothing was saved",
            ),
            (
                include_str!("../../../../user-std/dispd/src/program.rs"),
                "\"protected review shown\"",
            ),
            (
                include_str!("../../../../user-std/dispd/src/state/consent.rs"),
                "(\"Save (S)\", Choice::Once, 0x16)",
            ),
            (
                include_str!("../../../../user-std/llmfake/src/lib.rs"),
                "\"name\": \"Spending by customer\", \"kind\": \"csv\"",
            ),
            // What a look into the terminal says.
            (
                include_str!("../../../../user-std/suzuri/src/describe.rs"),
                "kind: \"folder\".into(),",
            ),
            (
                include_str!("../../../../user-std/sumi-exchange/src/semantics/text.rs"),
                "head.ours(\"open: \")",
            ),
        ] {
            assert!(source.contains(line), "{line}");
        }
        // It has to draw again after its first picture, so its own thread must not sleep.
        let signal = include_str!("../fixtures/signal.rs");
        assert!(signal.contains("std::thread::spawn(|| {\n                    std::thread::sleep"));
        let words = words(&SMALL, walk(), Path::new("shots"));
        let mut steps = steps(&words);
        steps.retain(|step| !matches!(step, Step::Within(_)));
        let frame = |size: &str| {
            format!(
                "26.866  windowd  client frame 1 pid 39 read+convert=4623us submit=943us size={size} serial=1"
            )
        };
        let gone = || "27.100  windowd  retired launch 3 (closed its window)".to_string();
        let over = |at, steps| {
            format!(
                "{at}  llmfake  llmfake: kept what Kokoro shows; an answer is over after {steps}"
            )
        };
        let shown = || "27.200  windowd  sheet shown after 210 ms".to_string();
        let lines = [
            "4.100  llmfake  llmfake: ready".to_string(),
            frame("310x210"),
            gone(),
            frame("1280x65"),
            shown(),
            frame("330x208").replace("serial=1", "serial=2"),
            gone(),
            frame("640x480"),
            frame("720x440"),
            frame("360x260"),
            gone(),
            gone(),
            frame("340x240"),
            gone(),
            frame("320x220"),
            gone(),
            frame("720x440"),
            frame("360x260"),
            gone(),
            gone(),
            frame("1280x65"),
            frame("1280x65"),
            frame("1280x222"),
            frame("1280x222"),
            shown(),
            "60.100  llmfake  llmfake: left during the silence, asked 6 bytes".to_string(),
            frame("350x250"),
            gone(),
            frame("800x600"),
            "70.100  dispd  prompt on 6".to_string(),
            "70.900  privd  run-as-root tee for shelltest: granted (password)".to_string(),
            frame("370x270"),
            gone(),
            frame("1280x87"),
            frame("1280x222"),
            "75.100  llmfake  llmfake: answered a call, 4 tools, 0 results".to_string(),
            "75.300  llmfake  llmfake: answered a result, 4 tools, 1 results".to_string(),
            over("75.500", "1 step"),
            frame("380x280"),
            gone(),
            // The third size of a window that is open. The panel gave it two.
            frame("1272x738").replace("serial=1", "serial=5"),
            frame("1280x65").replace("serial=1", "serial=25"),
            frame("1280x222").replace("serial=1", "serial=26"),
            "85.100  llmfake  llmfake: answered a call, 4 tools, 1 results".to_string(),
            "85.300  llmfake  llmfake: answered a result, 4 tools, 2 results".to_string(),
            over("85.500", "2 steps"),
            frame("390x290"),
            gone(),
            frame("1280x65").replace("serial=1", "serial=37"),
            frame("1280x222").replace("serial=1", "serial=38"),
            "95.100  llmfake  llmfake: answered a call, 4 tools, 2 results".to_string(),
            "95.300  llmfake  llmfake: answered a result, 4 tools, 3 results".to_string(),
            over("95.500", "3 steps"),
            frame("400x300"),
            gone(),
        ];
        let mut lines = lines.to_vec();
        let sizes = ["410x310", "420x320", "430x330", "440x340", "450x350"];
        for (size, over) in sizes.iter().zip(OVER) {
            let serials = ["41", "42", "43"].map(|n| format!("serial={n}"));
            for (high, serial) in ["1280x65", "1280x222", "1280x447"].iter().zip(serials) {
                lines.push(frame(high).replace("serial=1", &serial));
            }
            lines.push(format!(
                "98.900  llmfake  llmfake: kept what Kokoro shows; {over}"
            ));
            lines.push("99.100  dispd  protected review shown".into());
            lines.extend([frame(size), gone()]);
        }
        let all: Vec<_> = lines.iter().map(String::as_str).collect();
        assert_eq!(qemu::replay(&steps, &FAIL_ON, &all), Ok(true));
        for missing in 0..all.len() {
            let mut fewer = all.clone();
            fewer.remove(missing);
            let ends = qemu::replay(&steps, &FAIL_ON, &fewer);
            // It waits for ever, or goes on so late that it meets what must not come.
            assert_ne!(ends, Ok(true), "without line {missing}");
        }
        // As Sumi does it: the panel opens low, and gets higher only by the question. A step that waits for more
        // before that never ends.
        let is_low = |step: &Step| matches!(step, Step::Expect { text: NOTICE, .. });
        let low = steps.iter().position(is_low).unwrap();
        let ask = steps[low..]
            .iter()
            .position(|step| matches!(step, Step::Monitor("sendkey ret")));
        let before = &steps[low..low + ask.unwrap()];
        let is_high = |step: &Step| matches!(step, Step::Expect { text: TALK, .. });
        assert!(!before.iter().any(is_high));
        let mut wrong = steps.clone();
        wrong[low] = Step::Expect {
            tag: "windowd",
            text: TALK,
        };
        assert_eq!(qemu::replay(&wrong, &FAIL_ON, &all), Ok(false));
        // The answers can come before the picture of the higher panel.
        let high = lines.iter().rposition(|line| *line == frame("1280x222"));
        let mut early = all.clone();
        let picture = early.remove(high.unwrap());
        early.insert(high.unwrap() + 2, picture);
        assert_eq!(qemu::replay(&steps, &FAIL_ON, &early), Ok(true));
        // An old refusal is in the first picture of the next opening, and not in a later one.
        let low = lines
            .iter()
            .position(|line| *line == frame("1280x222"))
            .unwrap()
            - 2;
        assert_eq!(
            (&lines[low], &lines[low + 1]),
            (&frame("1280x65"), &frame("1280x65"))
        );
        let refused = frame("1280x87");
        let mut old = all.clone();
        old.insert(low, &refused);
        assert!(qemu::replay(&steps, &FAIL_ON, &old).is_err());
        let mut slow = all.clone();
        slow.insert(low + 1, &refused);
        assert_eq!(qemu::replay(&steps, &FAIL_ON, &slow), Ok(true));
        // A slow `windowd` now and then is in the log, and no more. Never at the first try is a fault.
        let times = times_in_front();
        let blind = |n| {
            format!(
                "44.1  llmfake  llmfake: kept what Kokoro shows; windows it could not see so far: {n}"
            )
        };
        let mut seldom = lines.clone();
        seldom.splice(6..6, (1..times).map(blind));
        let seldom: Vec<_> = seldom.iter().map(String::as_str).collect();
        assert_eq!(qemu::replay(&steps, &FAIL_ON, &seldom), Ok(true));
        assert!(qemu::replay(&steps, &FAIL_ON, &[&blind(times)]).is_err());
        // Without the model, the boot ends at once.
        for bad in [
            "4.100  llmfake  llmfake: FAIL bind 8081: in use",
            "4.200  init  llmfake crashed (exit 1)",
        ] {
            assert!(qemu::replay(&steps, &FAIL_ON, &[bad]).is_err(), "{bad}");
        }
    }

    /// How often Kokoro comes to the front in this walk, and so looks: when it opens, when the person
    /// goes back to it, and after each window that the shell opens in front of it.
    fn times_in_front() -> usize {
        let acts = walk();
        let is =
            |act: &Act, line: &str| matches!(act, Do(Step::Expect { text, .. }) if *text == line);
        let opens = acts.iter().position(|act| is(act, RUNNER));
        let after = &acts[opens.unwrap()..];
        // The last one goes when Kokoro is closed already.
        let closes = after.iter().position(|act| matches!(act, See("menu", _)));
        let after = &after[..closes.unwrap()];
        let gone = after.iter().filter(|act| is(act, "retired launch")).count();
        let switches = |act: &Act| matches!(act, Do(Step::Monitor("sendkey meta_l-tab")));
        let switches = after.iter().filter(|act| switches(act)).count();
        // Every other switch goes to the terminal.
        1 + gone + switches / 2
    }

    /// Without one of these the boot would prove less, and pass.
    #[test]
    fn the_check_adds_all_that_it_needs() {
        let added = with(b"program".to_vec(), b"model".to_vec(), Vec::new());
        assert_eq!(added.etc, [("models.toml".to_string(), MODELS.into())]);
        let calls = calls_chosen().into_bytes();
        let file = added.sys.iter().find(|f| f.path == "share/test/calls.toml");
        assert_eq!(file.unwrap().data, calls);
        assert_eq!(added.fail_on, FAIL_ON);
        assert_eq!(added.kokoro.as_deref(), Some(&b"program"[..]));
        let data = |path: &str| &added.sys.iter().find(|f| f.path == path).unwrap().data;
        assert_eq!(data("services/llmfake"), b"model");
        let shipped = include_bytes!("../../../../user-std/kokoro/Kokoro.app/app.toml");
        assert_eq!(data("share/test/Kokoro.app/app.toml"), shipped);
        assert_eq!(data("share/test/Kokoro.app/bin/kokoro"), b"program");
        // `boot` needs a guest, so this reads its text.
        let boot = "acceptance::boot(root, &files, &script, seconds, added.fail_on)?;";
        assert!(include_str!("../shop.rs").contains(boot));
    }

    /// Two commands look at the folder with nothing asked, and the last one then asks once.
    #[test]
    fn to_open_kokoro_asks_nobody() {
        let typed: Vec<_> = walk()
            .into_iter()
            .filter_map(|act| match act {
                Do(Step::Type(text)) => Some(text),
                _ => None,
            })
            .collect();
        // What is asked in the panel comes after that.
        let [
            before,
            a,
            b,
            opened,
            c,
            d,
            ASKED,
            again,
            "nt",
            AFTER,
            SHOP,
            CALLS,
            CALL,
            LOOKED,
            LOOK,
            SAW,
            FIND,
            FOUND,
            OFFER,
            NO_FILE,
            OFFER,
            FILE,
            OFFER,
            NUMBERED,
            OFFER,
            FOLDER,
            TAKES,
            OFFER,
            TAKEN,
        ] = typed[..]
        else {
            panic!("{typed:?}")
        };
        assert_eq!(([a, b], [c, d]), (OPENED, AGAIN));
        assert_eq!(opened, again);
        // It has the list at the first look, and sees into the terminal, now and after it came back.
        assert!(OPENED[1].contains("; ! grep 'cannot look' asked/shown && "));
        for (waits, folder) in [(OPENED[1], "/tmp"), (AGAIN[1], "/sys")] {
            assert!(waits.contains(&format!(
                "{folder}, nothing selected' | grep -v cannot; do "
            )));
        }
        // What Kokoro says is no question.
        assert!(OPENED[1].contains("asked/shown") && AGAIN[1].contains("/tmp/asked/shown"));
        assert!(before.contains("test ! -e /tmp/asked/1 && /sys/share/test/signal"));
        assert!(ASKED.starts_with("test ! -e /tmp/asked/1 && ask hello && test -e /tmp/asked/1 "));
        // One Return is for the menu of Kokoro, and eight ask. One more is held down.
        let returns = |act: &Act| matches!(act, Do(Step::Monitor("sendkey ret")));
        assert_eq!(walk().iter().filter(|act| returns(act)).count(), 9);
    }

    /// The first request has no window in it, and the second one has their names and nothing else. What must
    /// not be there is on the screen of the terminal at that time, as it was just typed.
    #[test]
    fn what_the_model_looked_up_holds_names_only() {
        for part in [
            "until grep '1 step. Nothing was changed.' /tmp/asked/shown; do sleep 1; done; ",
            "grep 'calls on this computer.*2 windows' /tmp/asked/shown && ",
            "test ! -e /tmp/asked/5 && ",
            "! grep Suzuri /tmp/asked/3 && ! grep 'Print Shop' /tmp/asked/3 && ",
            "grep 'Print Shop' /tmp/asked/4 && grep 'Suzuri.*/sys' /tmp/asked/4 && ",
            "! grep signal /tmp/asked/4 && ",
        ] {
            assert!(LOOKED.contains(part), "{part}");
        }
        assert!([SHOP, CALLS].iter().all(|line| !line.contains("cd ")));
        assert!(CALLS.contains("signal") && AGAIN[0] == "cd /sys\n");
        // The rules do not have the word themselves, so if it is there it came from the window.
        for text in [
            include_str!("../../../../frameworks/ai/src/tools.rs"),
            include_str!("../../../../frameworks/ai/src/itself.rs"),
        ] {
            assert!(!text.contains("signal") && !text.contains("Suzuri"));
        }
        // Print Shop was open before the question.
        let at = |wanted: &str| {
            walk()
                .iter()
                .position(|act| matches!(act, Do(Step::Type(text)) if *text == wanted))
                .unwrap()
        };
        assert!(at(SHOP) < at(CALLS) && at(CALLS) < at(CALL) && at(CALL) < at(LOOKED));
    }

    /// Of five boxes one ends with a no and one comes to a taken name, and each needs its own press before it. While
    /// Return is held down no box may come, and nothing is typed into a window that has just come.
    #[test]
    fn a_file_needs_two_presses() {
        // The broker requires an existing documents folder before it can show the first box.
        assert!(FOUND.contains("mkdir -p ~/documents && /sys/share/test/signal 400 300"));
        assert!(!NO_FILE.contains("mkdir"));
        let acts = saves();
        let at = |wanted: &dyn Fn(&Step) -> bool| -> Vec<usize> {
            let is = |act: &Act| matches!(act, Do(step) if wanted(step));
            (0..acts.len()).filter(|n| is(&acts[*n])).collect()
        };
        let keys = |line| at(&move |step| matches!(step, Step::Monitor(key) if *key == line));
        let boxes = at(&|step| matches!(step, Step::Expect { text: BOX, .. }));
        let forbids = at(&|step| matches!(step, Step::Forbid { text: BOX, .. }));
        let allows = at(&|step| matches!(step, Step::Allow { text: BOX, .. }));
        assert_eq!([boxes.len(), forbids.len(), allows.len()], [5; 3]);
        for ((from, to), its) in forbids.iter().zip(&allows).zip(&boxes) {
            assert!(from < to && to < its);
        }
        let held = keys("sendkey ret 3000");
        assert_eq!((held.len(), HELD), (1, 3000));
        assert!(held[0] < forbids[0]);
        assert!(matches!(acts[forbids[0] + 1], Do(Step::Pause(ms)) if ms > HELD));
        // Each box closes with one key, after a rest.
        let yes = keys("sendkey s");
        assert_eq!(yes.len(), 4);
        for key in yes.iter().chain(&keys("sendkey esc")) {
            assert!(matches!(acts[key - 1], Do(Step::Pause(ms)) if ms >= REST));
        }
        // The name is taken after the box has found it free, and long before the box is over.
        assert!(TAKES.find("Sumi asks you now").unwrap() < TAKES.find("echo mine").unwrap());
        assert!(!TAKES.contains("/signal"));
        assert!(TAKES.ends_with("grep 'Sumi asks you now' > /tmp/claimed\n"));
        assert!(TAKEN.contains("grep 'Sumi asks you now' /tmp/claimed && "));
        let closed = acts
            .iter()
            .position(|act| matches!(act, See("taken-closed", _)))
            .unwrap();
        let signals =
            at(&|step| matches!(step, Step::Type(line) if line.contains("/signal 450 350")));
        assert_eq!(signals.len(), 1);
        assert!(signals[0] > closed);
        let waits = at(&|step| matches!(step, Step::Pause(20_000)));
        assert!(waits[0] > boxes[4] && waits[0] < yes[3]);
    }
}

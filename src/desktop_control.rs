//! Desktop control: the `desktop` tool looks at the screen and clicks, types and
//! presses keys, for work no other tool reaches (a GUI app, a dialog). Off unless the
//! user's own config turns it on, and every action asks first unless a rule allows it
//! (YOLO mode aside). It drives the desktop through each platform's own programs:
//!
//! - X11: `xdotool`, with `maim` or ImageMagick's `import` for screenshots;
//! - Wayland: `grim` (wlroots) or `spectacle` (KDE) for screenshots, `ydotool` (its
//!   `ydotoold` running) for the mouse and keyboard;
//! - macOS: `screencapture` and `cliclick`;
//! - Windows: PowerShell.
//!
//! ```toml
//! [desktop]
//! enabled = true
//! backend = "x11"     # or "wayland", "macos", "windows" (default: this session's)
//! ```
//!
//! Screenshots go to the model scaled to fit 1280×800; positions it gives are in that
//! picture's pixels and are scaled back to the screen's.

use base64::Engine as _;
use serde::Deserialize;
use serde_json::{Value, json};
use std::process::{Command, Stdio};
use std::sync::Mutex;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub enabled: bool,
    pub backend: Option<String>,
}

/// The largest picture the model is sent.
const FIT: (u32, u32) = (1280, 800);

/// Screen pixels per picture pixel, from the last screenshot (1 before one is taken).
static SCALE: Mutex<f64> = Mutex::new(1.0);

pub fn spec() -> crate::providers::ToolSpec {
    crate::providers::ToolSpec {
        name: "desktop".into(),
        description: "Look at the user's screen and use the mouse and keyboard, for apps no other tool reaches. \
            Take a `screenshot` first; positions are pixels in the last screenshot. `click` (button left, right \
            or middle; double for a double click), `move`, `scroll` (dy: lines, positive is down), `type` text, \
            or press a `key` combination such as \"ctrl+s\", \"Return\" or \"alt+tab\". Take another screenshot to \
            check what happened. Each action asks the user first."
            .into(),
        schema: json!({"type": "object", "properties": {
            "action": {"type": "string", "enum": ["screenshot", "click", "move", "scroll", "type", "key"]},
            "x": {"type": "integer"},
            "y": {"type": "integer"},
            "button": {"type": "string", "enum": ["left", "right", "middle"]},
            "double": {"type": "boolean"},
            "dy": {"type": "integer"},
            "text": {"type": "string"},
            "keys": {"type": "string", "description": "e.g. ctrl+s, Return, alt+tab, shift+Tab"}
        }, "required": ["action"]}),
    }
}

/// Which desktop this is.
fn backend(settings: &Settings) -> String {
    if let Some(chosen) = settings.backend.as_deref().filter(|b| !b.is_empty()) {
        return chosen.to_owned();
    }
    if cfg!(target_os = "macos") {
        "macos".into()
    } else if cfg!(windows) {
        "windows".into()
    } else if std::env::var_os("WAYLAND_DISPLAY").is_some()
        || std::env::var("XDG_SESSION_TYPE").is_ok_and(|t| t == "wayland")
    {
        "wayland".into()
    } else {
        "x11".into()
    }
}

/// Runs `program` with `args`; its output, or what went wrong.
fn run(program: &str, args: &[String]) -> anyhow::Result<Vec<u8>> {
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| anyhow::anyhow!("couldn't run {program} ({e}); is it installed?"))?;
    anyhow::ensure!(
        output.status.success(),
        "{program} failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(output.stdout)
}

fn have(program: &str) -> bool {
    crate::policy::which(program).is_some()
}

/// The whole screen as image bytes.
fn capture(backend: &str) -> anyhow::Result<Vec<u8>> {
    let file =
        std::env::temp_dir().join(format!("mage-screen-{}.png", uuid::Uuid::new_v4().simple()));
    let path = file.display().to_string();
    let bytes = match backend {
        "x11" if have("maim") => run("maim", &[])?,
        "x11" => run("import", &["-window".into(), "root".into(), "png:-".into()])?,
        "wayland" if have("grim") => run("grim", &["-".into()])?,
        "wayland" => {
            run(
                "spectacle",
                &[
                    "-b".into(),
                    "-n".into(),
                    "-f".into(),
                    "-o".into(),
                    path.clone(),
                ],
            )?;
            std::fs::read(&file)?
        }
        "macos" => {
            run(
                "screencapture",
                &["-x".into(), "-t".into(), "png".into(), path.clone()],
            )?;
            std::fs::read(&file)?
        }
        "windows" => {
            let script = format!(
                "Add-Type -AssemblyName System.Windows.Forms,System.Drawing; \
                 $b = [System.Windows.Forms.SystemInformation]::VirtualScreen; \
                 $i = New-Object System.Drawing.Bitmap $b.Width, $b.Height; \
                 $g = [System.Drawing.Graphics]::FromImage($i); \
                 $g.CopyFromScreen($b.Left, $b.Top, 0, 0, $i.Size); \
                 $i.Save('{}', [System.Drawing.Imaging.ImageFormat]::Png)",
                path.replace('\'', "''")
            );
            run(
                "powershell",
                &["-NoProfile".into(), "-Command".into(), script],
            )?;
            std::fs::read(&file)?
        }
        other => anyhow::bail!("[desktop] backend {other:?}: use x11, wayland, macos or windows"),
    };
    let _ = std::fs::remove_file(&file);
    Ok(bytes)
}

/// The size of the screen in the units clicks use, when that differs from the
/// screenshot's pixels (macOS: points, on a Retina screen half the pixels).
fn input_width(backend: &str) -> Option<f64> {
    if backend != "macos" {
        return None;
    }
    let bounds = run(
        "osascript",
        &[
            "-e".into(),
            "tell application \"Finder\" to get bounds of window of desktop".into(),
        ],
    )
    .ok()?;
    String::from_utf8_lossy(&bounds)
        .split(',')
        .nth(2)?
        .trim()
        .parse()
        .ok()
}

/// The screenshot scaled to fit, as PNG; and screen units per picture pixel.
fn fit(bytes: &[u8], input_width: Option<f64>) -> anyhow::Result<(Vec<u8>, u32, u32, f64)> {
    let picture = image::load_from_memory(bytes)?;
    let (w, h) = (picture.width(), picture.height());
    let ratio = (FIT.0 as f64 / w as f64)
        .min(FIT.1 as f64 / h as f64)
        .min(1.0);
    let (fw, fh) = (
        ((w as f64) * ratio).round() as u32,
        ((h as f64) * ratio).round() as u32,
    );
    let scaled = if ratio < 1.0 {
        picture.resize_exact(fw, fh, image::imageops::FilterType::Triangle)
    } else {
        picture
    };
    let mut png = Vec::new();
    scaled.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)?;
    let scale = input_width.unwrap_or(w as f64) / fw as f64;
    Ok((png, fw, fh, scale))
}

/// A position in the last screenshot, in screen units.
fn at(input: &Value) -> anyhow::Result<(i64, i64)> {
    let (x, y) = (input["x"].as_f64(), input["y"].as_f64());
    let (Some(x), Some(y)) = (x, y) else {
        anyhow::bail!("give the position as `x` and `y` (pixels in the last screenshot)");
    };
    let scale = *SCALE.lock().unwrap_or_else(|e| e.into_inner());
    Ok(((x * scale).round() as i64, (y * scale).round() as i64))
}

/// "ctrl+shift+t" as (modifiers, key).
fn combo(keys: &str) -> (Vec<String>, String) {
    let mut parts: Vec<String> = keys
        .split('+')
        .map(|p| p.trim().to_owned())
        .filter(|p| !p.is_empty())
        .collect();
    let key = parts.pop().unwrap_or_default();
    (
        parts.into_iter().map(|m| m.to_ascii_lowercase()).collect(),
        key,
    )
}

/// Linux input event codes for ydotool, for the keys people name.
fn evdev(name: &str) -> Option<u32> {
    let lower = name.to_ascii_lowercase();
    let letters = "qwertyuiop";
    let row2 = "asdfghjkl";
    let row3 = "zxcvbnm";
    if lower.chars().count() == 1 {
        let c = lower.chars().next()?;
        if let Some(i) = letters.find(c) {
            return Some(16 + i as u32);
        }
        if let Some(i) = row2.find(c) {
            return Some(30 + i as u32);
        }
        if let Some(i) = row3.find(c) {
            return Some(44 + i as u32);
        }
        if c.is_ascii_digit() {
            return Some(if c == '0' { 11 } else { 1 + c.to_digit(10)? });
        }
    }
    if let Some(n) = lower.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()) {
        return match n {
            1..=10 => Some(58 + n),
            11 => Some(87),
            12 => Some(88),
            _ => None,
        };
    }
    Some(match lower.as_str() {
        "ctrl" | "control" => 29,
        "shift" => 42,
        "alt" => 56,
        "super" | "meta" | "win" | "cmd" => 125,
        "return" | "enter" => 28,
        "tab" => 15,
        "escape" | "esc" => 1,
        "backspace" => 14,
        "delete" => 111,
        "space" => 57,
        "up" => 103,
        "down" => 108,
        "left" => 105,
        "right" => 106,
        "home" => 102,
        "end" => 107,
        "pageup" | "page_up" => 104,
        "pagedown" | "page_down" => 109,
        _ => return None,
    })
}

/// The program and arguments that do one action on `backend`.
fn command(backend: &str, input: &Value) -> anyhow::Result<Vec<(String, Vec<String>)>> {
    let action = input["action"].as_str().unwrap_or_default();
    let button = input["button"].as_str().unwrap_or("left");
    let double = input["double"].as_bool().unwrap_or(false);
    let text = input["text"].as_str().unwrap_or_default().to_owned();
    let keys = input["keys"].as_str().unwrap_or_default().to_owned();
    let dy = input["dy"].as_i64().unwrap_or(3);
    let one = |program: &str, args: Vec<String>| vec![(program.to_owned(), args)];
    let s = |v: &[&str]| v.iter().map(|a| a.to_string()).collect::<Vec<_>>();
    Ok(match (backend, action) {
        ("x11", "move") => {
            let (x, y) = at(input)?;
            one("xdotool", s(&["mousemove", &x.to_string(), &y.to_string()]))
        }
        ("x11", "click") => {
            let (x, y) = at(input)?;
            let n = match button {
                "right" => "3",
                "middle" => "2",
                _ => "1",
            };
            let mut args = s(&["mousemove", &x.to_string(), &y.to_string(), "click"]);
            if double {
                args.extend(s(&["--repeat", "2"]));
            }
            args.push(n.into());
            one("xdotool", args)
        }
        ("x11", "scroll") => {
            let n = if dy < 0 { "4" } else { "5" };
            one(
                "xdotool",
                s(&[
                    "click",
                    "--repeat",
                    &dy.unsigned_abs().max(1).to_string(),
                    n,
                ]),
            )
        }
        ("x11", "type") => one("xdotool", s(&["type", "--delay", "12", "--", &text])),
        ("x11", "key") => one("xdotool", s(&["key", "--", &keys])),
        ("wayland", "move") => {
            let (x, y) = at(input)?;
            one(
                "ydotool",
                s(&[
                    "mousemove",
                    "--absolute",
                    "-x",
                    &x.to_string(),
                    "-y",
                    &y.to_string(),
                ]),
            )
        }
        ("wayland", "click") => {
            let (x, y) = at(input)?;
            let code = match button {
                "right" => "0xC1",
                "middle" => "0xC2",
                _ => "0xC0",
            };
            let mut click = s(&["click"]);
            if double {
                click.extend(s(&["--repeat", "2"]));
            }
            click.push(code.into());
            vec![
                (
                    "ydotool".into(),
                    s(&[
                        "mousemove",
                        "--absolute",
                        "-x",
                        &x.to_string(),
                        "-y",
                        &y.to_string(),
                    ]),
                ),
                ("ydotool".into(), click),
            ]
        }
        ("wayland", "scroll") => one(
            "ydotool",
            s(&["mousemove", "--wheel", "-x", "0", "-y", &(-dy).to_string()]),
        ),
        ("wayland", "type") => one("ydotool", s(&["type", "--", &text])),
        ("wayland", "key") => {
            let (mods, key) = combo(&keys);
            let mut codes = Vec::new();
            for name in mods.iter().chain(std::iter::once(&key)) {
                codes.push(
                    evdev(name)
                        .ok_or_else(|| anyhow::anyhow!("no key called {name:?} for ydotool"))?,
                );
            }
            let mut args = s(&["key"]);
            args.extend(codes.iter().map(|c| format!("{c}:1")));
            args.extend(codes.iter().rev().map(|c| format!("{c}:0")));
            one("ydotool", args)
        }
        ("macos", "move") => {
            let (x, y) = at(input)?;
            one("cliclick", vec![format!("m:{x},{y}")])
        }
        ("macos", "click") => {
            let (x, y) = at(input)?;
            let verb = match (button, double) {
                ("right", _) => "rc",
                (_, true) => "dc",
                _ => "c",
            };
            one("cliclick", vec![format!("{verb}:{x},{y}")])
        }
        ("macos", "scroll") => {
            // cliclick doesn't scroll; AppleScript's key codes 125/126 are the arrow keys.
            let code = if dy < 0 { 126 } else { 125 };
            let script = format!(
                "tell application \"System Events\" to repeat {} times\nkey code {code}\nend repeat",
                dy.unsigned_abs().max(1)
            );
            one("osascript", vec!["-e".into(), script])
        }
        ("macos", "type") => one("cliclick", vec![format!("t:{text}")]),
        ("macos", "key") => {
            let (mods, key) = combo(&keys);
            let mods: Vec<&str> = mods
                .iter()
                .map(|m| match m.as_str() {
                    "ctrl" | "control" => "ctrl",
                    "alt" | "option" => "alt",
                    "shift" => "shift",
                    _ => "cmd",
                })
                .collect();
            let named = match key.to_ascii_lowercase().as_str() {
                "return" | "enter" => Some("return"),
                "escape" | "esc" => Some("esc"),
                "tab" => Some("tab"),
                "space" => Some("space"),
                "backspace" | "delete" => Some("delete"),
                "up" => Some("arrow-up"),
                "down" => Some("arrow-down"),
                "left" => Some("arrow-left"),
                "right" => Some("arrow-right"),
                "home" => Some("home"),
                "end" => Some("end"),
                _ => None,
            };
            let mut args = Vec::new();
            if !mods.is_empty() {
                args.push(format!("kd:{}", mods.join(",")));
            }
            args.push(match named {
                Some(name) => format!("kp:{name}"),
                None => format!("t:{key}"),
            });
            if !mods.is_empty() {
                args.push(format!("ku:{}", mods.join(",")));
            }
            one("cliclick", args)
        }
        ("windows", _) => {
            let prelude = "Add-Type -AssemblyName System.Windows.Forms; \
                Add-Type -Namespace W -Name U -MemberDefinition '[DllImport(\"user32.dll\")] public static extern bool SetCursorPos(int x,int y); [DllImport(\"user32.dll\")] public static extern void mouse_event(int f,int x,int y,int d,int e);';";
            let body = match action {
                "move" => {
                    let (x, y) = at(input)?;
                    format!("[W.U]::SetCursorPos({x},{y})")
                }
                "click" => {
                    let (x, y) = at(input)?;
                    let (down, up) = match button {
                        "right" => (8, 16),
                        "middle" => (32, 64),
                        _ => (2, 4),
                    };
                    let once = format!(
                        "[W.U]::mouse_event({down},0,0,0,0); [W.U]::mouse_event({up},0,0,0,0)"
                    );
                    format!(
                        "[W.U]::SetCursorPos({x},{y}); {once}{}",
                        if double {
                            format!("; {once}")
                        } else {
                            String::new()
                        }
                    )
                }
                "scroll" => format!("[W.U]::mouse_event(2048,0,0,{},0)", -dy * 120),
                "type" => format!(
                    "[System.Windows.Forms.SendKeys]::SendWait('{}')",
                    sendkeys_text(&text).replace('\'', "''")
                ),
                "key" => format!(
                    "[System.Windows.Forms.SendKeys]::SendWait('{}')",
                    sendkeys_combo(&keys).replace('\'', "''")
                ),
                other => anyhow::bail!("unknown action {other:?}"),
            };
            one(
                "powershell",
                vec![
                    "-NoProfile".into(),
                    "-Command".into(),
                    format!("{prelude} {body}"),
                ],
            )
        }
        (_, other) => anyhow::bail!("unknown action {other:?}"),
    })
}

/// Text for SendKeys, with its special characters escaped.
fn sendkeys_text(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '+' | '^' | '%' | '~' | '(' | ')' | '{' | '}' | '[' | ']' => format!("{{{c}}}"),
            '\n' => "{ENTER}".into(),
            c => c.to_string(),
        })
        .collect()
}

/// "ctrl+s" as SendKeys writes it ("^s").
fn sendkeys_combo(keys: &str) -> String {
    let (mods, key) = combo(keys);
    let mut out: String = mods
        .iter()
        .map(|m| match m.as_str() {
            "ctrl" | "control" => "^",
            "shift" => "+",
            "alt" => "%",
            _ => "",
        })
        .collect();
    let named = match key.to_ascii_lowercase().as_str() {
        "return" | "enter" => "{ENTER}".to_owned(),
        "escape" | "esc" => "{ESC}".into(),
        "tab" => "{TAB}".into(),
        "backspace" => "{BACKSPACE}".into(),
        "delete" => "{DELETE}".into(),
        "up" => "{UP}".into(),
        "down" => "{DOWN}".into(),
        "left" => "{LEFT}".into(),
        "right" => "{RIGHT}".into(),
        "home" => "{HOME}".into(),
        "end" => "{END}".into(),
        "space" => " ".into(),
        k if k.starts_with('f') && k[1..].parse::<u32>().is_ok() => {
            format!("{{{}}}", k.to_uppercase())
        }
        _ => sendkeys_text(&key.to_ascii_lowercase()),
    };
    out.push_str(&named);
    out
}

/// Runs the `desktop` tool: the text for the model, and a screenshot when it took one.
pub fn tool(settings: &Settings, input: &Value) -> anyhow::Result<(String, Vec<(String, String)>)> {
    anyhow::ensure!(
        settings.enabled,
        "desktop control is off: [desktop] enabled = true in your config turns it on"
    );
    let backend = backend(settings);
    if input["action"].as_str() == Some("screenshot") {
        let shot = capture(&backend)?;
        let (png, w, h, scale) = fit(&shot, input_width(&backend))?;
        *SCALE.lock().unwrap_or_else(|e| e.into_inner()) = scale;
        let data = base64::engine::general_purpose::STANDARD.encode(png);
        return Ok((
            format!("The screen ({w}×{h}; positions are in these pixels)."),
            vec![("image/png".into(), data)],
        ));
    }
    for (program, args) in command(&backend, input)? {
        run(&program, &args)?;
    }
    Ok((
        "Done. Take a screenshot to see the result.".into(),
        Vec::new(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_become_each_desktops_commands() {
        *SCALE.lock().unwrap() = 2.0;
        let click = json!({"action": "click", "x": 10, "y": 20, "double": true});
        assert_eq!(
            command("x11", &click).unwrap(),
            [(
                "xdotool".to_owned(),
                vec!["mousemove", "20", "40", "click", "--repeat", "2", "1"]
                    .into_iter()
                    .map(String::from)
                    .collect::<Vec<_>>()
            )]
        );
        assert_eq!(command("macos", &click).unwrap()[0].1, ["dc:20,40"]);
        let wayland = command("wayland", &json!({"action": "key", "keys": "ctrl+s"})).unwrap();
        assert_eq!(wayland[0].1, ["key", "29:1", "31:1", "31:0", "29:0"]);
        assert_eq!(
            command("macos", &json!({"action": "key", "keys": "cmd+shift+t"})).unwrap()[0].1,
            ["kd:cmd,shift", "t:t", "ku:cmd,shift"]
        );
        assert!(
            command("x11", &json!({"action": "click"})).is_err(),
            "needs a position"
        );
        assert!(
            command(
                "wayland",
                &json!({"action": "key", "keys": "ctrl+nosuchkey"})
            )
            .is_err()
        );
        *SCALE.lock().unwrap() = 1.0;
    }

    #[test]
    fn windows_keys_are_written_for_sendkeys() {
        assert_eq!(sendkeys_combo("ctrl+s"), "^s");
        assert_eq!(sendkeys_combo("alt+F4"), "%{F4}");
        assert_eq!(sendkeys_combo("shift+Tab"), "+{TAB}");
        assert_eq!(sendkeys_text("1+1 (x)\n"), "1{+}1 {(}x{)}{ENTER}");
    }

    #[test]
    fn screenshots_are_fit_and_remember_their_scale() {
        let picture = image::RgbImage::from_pixel(2560, 1600, image::Rgb([10, 20, 30]));
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(picture)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let (_, w, h, scale) = fit(&png, None).unwrap();
        assert_eq!((w, h, scale), (1280, 800, 2.0));
        // A Retina Mac clicks in points: half the pixels.
        assert_eq!(fit(&png, Some(1280.0)).unwrap().3, 1.0);
    }

    /// The real thing on an X server of its own (never the user's desktop):
    /// `MAGE_DESKTOP_TEST=<file the xterm writes> DISPLAY=:97 cargo test desktop_control -- --ignored`
    /// with Xvfb :97 running an xterm at the top left that runs `cat > <file>`.
    #[test]
    #[ignore]
    fn screenshots_clicks_and_types_on_x11() {
        assert_eq!(
            std::env::var("DISPLAY").as_deref(),
            Ok(":97"),
            "only on the test display"
        );
        let out = std::env::var("MAGE_DESKTOP_TEST").expect("MAGE_DESKTOP_TEST");
        let settings = Settings {
            enabled: true,
            backend: Some("x11".into()),
        };
        let (text, images) = tool(&settings, &json!({"action": "screenshot"})).unwrap();
        assert!(text.contains("1280×800"), "{text}");
        assert_eq!(images[0].0, "image/png");
        tool(&settings, &json!({"action": "click", "x": 100, "y": 60})).unwrap();
        tool(
            &settings,
            &json!({"action": "type", "text": "hello from mage"}),
        )
        .unwrap();
        tool(&settings, &json!({"action": "key", "keys": "Return"})).unwrap();
        tool(&settings, &json!({"action": "key", "keys": "ctrl+d"})).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert_eq!(std::fs::read_to_string(out).unwrap(), "hello from mage\n");
    }

    #[test]
    fn it_does_nothing_while_off() {
        let error = tool(&Settings::default(), &json!({"action": "screenshot"})).unwrap_err();
        assert!(error.to_string().contains("enabled = true"));
    }
}

//! Voice: talking to mage and hearing it answer, and a wake word that starts it
//! hands-free. Sound goes in and out through ffmpeg and ffplay, like video. Speech
//! becomes text with OpenAI's transcription (builds with `cloud`, the OpenAI key) or
//! whisper.cpp's `whisper-cli` on this machine; answers are spoken by OpenAI's speech,
//! Piper, espeak-ng or macOS's `say`. The wake word only ever listens locally (with
//! whisper.cpp), so nothing is sent anywhere until it's heard.
//!
//! ```toml
//! [voice]
//! listen = "whisper"            # or "openai" (default: whisper when a model is set)
//! whisper_model = "~/models/ggml-base.en.bin"
//! speak = "piper"               # or "openai", "espeak", "say", "off"
//! voice = "~/voices/en_US-amy-medium.onnx"   # piper model, OpenAI or espeak voice
//! wake_word = "hey mage"
//! wake_model = "~/models/ggml-tiny.en.bin"   # small and quick (default: whisper_model)
//! input = "pulse:default"       # ffmpeg's input format:device (Windows: "dshow:audio=Mic")
//! language = "en"
//! ```

use serde::Deserialize;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub listen: Option<String>,
    pub speak: Option<String>,
    pub whisper_model: Option<String>,
    pub wake_model: Option<String>,
    pub wake_word: Option<String>,
    pub voice: Option<String>,
    pub input: Option<String>,
    pub language: Option<String>,
}

/// `~/` at the start of a path is the home folder.
fn expand(path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => dirs::home_dir().unwrap_or_default().join(rest),
        None => PathBuf::from(path),
    }
}

impl Settings {
    /// How speech becomes text: "whisper" or "openai".
    pub fn listener(&self) -> &str {
        match self.listen.as_deref() {
            Some(choice) if !choice.is_empty() => choice,
            _ if self.whisper_model.is_some() || !cfg!(feature = "cloud") => "whisper",
            _ => "openai",
        }
    }

    /// How answers are spoken: "openai", "piper", "espeak", "say" or "off".
    pub fn speaker(&self) -> &str {
        match self.speak.as_deref() {
            Some(choice) if !choice.is_empty() => choice,
            _ if cfg!(target_os = "macos") => "say",
            _ if cfg!(feature = "cloud") => "openai",
            _ => "espeak",
        }
    }

    pub fn wake_word(&self) -> String {
        self.wake_word
            .clone()
            .filter(|w| !w.trim().is_empty())
            .unwrap_or_else(|| "hey mage".into())
    }

    /// ffmpeg's arguments for the microphone.
    fn input_args(&self) -> anyhow::Result<Vec<String>> {
        let (format, device) = match self.input.as_deref().filter(|i| !i.is_empty()) {
            Some(input) => input
                .split_once(':')
                .map(|(f, d)| (f.to_owned(), d.to_owned()))
                .ok_or_else(|| {
                    anyhow::anyhow!("[voice] input {input:?}: write it as format:device")
                })?,
            None if cfg!(target_os = "macos") => ("avfoundation".into(), ":0".into()),
            None if cfg!(target_os = "linux") => ("pulse".into(), "default".into()),
            None => anyhow::bail!(
                "[voice] input: name the microphone, e.g. \"dshow:audio=Microphone\" (ffmpeg -list_devices true -f dshow -i dummy lists them)"
            ),
        };
        Ok(vec!["-f".into(), format, "-i".into(), device])
    }
}

/// Where recordings go while they're used.
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join("mage-voice");
    let _ = std::fs::create_dir_all(&dir);
    dir.join(format!("{name}-{}.wav", uuid::Uuid::new_v4().simple()))
}

/// What ffmpeg's `silencedetect` reports, and how far the recording has got.
#[derive(Debug, PartialEq)]
enum Heard {
    /// A quiet stretch starting at this many seconds.
    SilenceStart(f64),
    /// The quiet stretch is over: someone's speaking.
    SilenceEnd,
    /// The recording has reached this many seconds.
    Progress(f64),
}

fn parse_line(line: &str) -> Option<Heard> {
    if let Some(rest) = line.split("silence_start: ").nth(1) {
        return rest
            .split_whitespace()
            .next()?
            .parse()
            .ok()
            .map(Heard::SilenceStart);
    }
    if line.contains("silence_end: ") {
        return Some(Heard::SilenceEnd);
    }
    let time = line.split("time=").nth(1)?.split_whitespace().next()?;
    let mut parts = time.split(':').map(|p| p.parse::<f64>().ok());
    let (h, m, s) = (parts.next()??, parts.next()??, parts.next()??);
    Some(Heard::Progress(h * 3600.0 + m * 60.0 + s))
}

/// When to stop: after someone has spoken and then gone quiet, or when nobody has
/// spoken for `wait` seconds.
#[derive(Default)]
struct Ear {
    spoke: bool,
    quiet_since_start: bool,
}

impl Ear {
    /// Whether to stop, and whether anything was said.
    fn hear(&mut self, heard: Heard, wait: f64) -> Option<bool> {
        match heard {
            // Quiet from the very start isn't the end of anything.
            Heard::SilenceStart(at) if at < 0.3 && !self.spoke => {
                self.quiet_since_start = true;
                None
            }
            Heard::SilenceStart(_) => Some(true),
            Heard::SilenceEnd => {
                self.spoke = true;
                self.quiet_since_start = false;
                None
            }
            Heard::Progress(at) if !self.spoke && self.quiet_since_start && at > wait => {
                Some(false)
            }
            Heard::Progress(_) => None,
        }
    }
}

/// Records from the microphone until the speaker pauses (or `stop` is set, or
/// `longest` passes). The recording, or `None` when nobody spoke.
pub fn record(
    settings: &Settings,
    longest: Duration,
    stop: Arc<AtomicBool>,
) -> anyhow::Result<Option<PathBuf>> {
    let path = scratch("said");
    let mut child = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-nostdin",
            "-y",
            "-loglevel",
            "info",
            "-stats",
        ])
        .args(settings.input_args()?)
        .args([
            "-ac",
            "1",
            "-ar",
            "16000",
            "-af",
            "silencedetect=noise=-35dB:d=1.2",
            "-t",
        ])
        .arg(format!("{}", longest.as_secs_f64()))
        .arg(&path)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| anyhow::anyhow!("couldn't start ffmpeg to listen ({e}); is it installed?"))?;
    let stderr = child.stderr.take().expect("piped");
    let mut ear = Ear::default();
    let mut said = true;
    // ffmpeg ends progress lines with \r, not \n.
    let mut reader = BufReader::new(stderr);
    let mut buffer = Vec::new();
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        buffer.clear();
        let n = reader.read_until(b'\r', &mut buffer).unwrap_or(0);
        if n == 0 {
            break;
        }
        for line in String::from_utf8_lossy(&buffer).split('\n') {
            if let Some(heard) = parse_line(line)
                && let Some(spoke) = ear.hear(heard, 8.0)
            {
                said = spoke;
                stop.store(true, Ordering::Relaxed);
            }
        }
    }
    // `q` ends the recording cleanly, so the file is whole.
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(b"q");
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while child.try_wait()?.is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(30));
    }
    let _ = child.kill();
    let _ = child.wait();
    if !said || !path.exists() {
        let _ = std::fs::remove_file(&path);
        return Ok(None);
    }
    Ok(Some(path))
}

/// A fixed clip, for listening for the wake word.
fn clip(settings: &Settings, seconds: f64) -> anyhow::Result<PathBuf> {
    let path = scratch("wake");
    let status = Command::new("ffmpeg")
        .args(["-hide_banner", "-nostdin", "-y", "-loglevel", "error"])
        .args(settings.input_args()?)
        .args(["-ac", "1", "-ar", "16000", "-t"])
        .arg(format!("{seconds}"))
        .arg(&path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| anyhow::anyhow!("couldn't start ffmpeg to listen ({e}); is it installed?"))?;
    anyhow::ensure!(
        status.success(),
        "ffmpeg couldn't record from the microphone"
    );
    Ok(path)
}

/// whisper.cpp on this machine, with `model`.
fn whisper(model: &str, wav: &Path, language: Option<&str>) -> anyhow::Result<String> {
    let model = expand(model);
    anyhow::ensure!(
        model.is_file(),
        "the whisper model {} isn't there",
        model.display()
    );
    let mut command = Command::new("whisper-cli");
    command
        .arg("-m")
        .arg(&model)
        .arg("-f")
        .arg(wav)
        .args(["-nt", "-np"]);
    if let Some(language) = language.filter(|l| !l.is_empty()) {
        command.args(["-l", language]);
    }
    let output = command
        .stdin(Stdio::null())
        .output()
        .map_err(|e| anyhow::anyhow!("couldn't run whisper-cli ({e}); install whisper.cpp"))?;
    anyhow::ensure!(
        output.status.success(),
        "whisper-cli failed: {}",
        String::from_utf8_lossy(&output.stderr)
            .lines()
            .last()
            .unwrap_or_default()
    );
    Ok(clean_transcript(&String::from_utf8_lossy(&output.stdout)))
}

/// Whisper's text without the markers it writes for sounds that aren't speech.
fn clean_transcript(text: &str) -> String {
    let mut out = String::new();
    let mut depth = 0;
    for c in text.chars() {
        match c {
            '[' | '(' => depth += 1,
            ']' | ')' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether `heard` contains the wake word, ignoring case and punctuation, and close
/// enough: speech recognition often gets a word a letter or two wrong ("mage" heard
/// as "crock" or "crap"), and a false start only means one recording.
fn has_wake_word(heard: &str, word: &str) -> bool {
    let words = |s: &str| -> Vec<String> {
        s.to_lowercase()
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { ' ' })
            .collect::<String>()
            .split_whitespace()
            .map(str::to_owned)
            .collect()
    };
    let (heard, wanted) = (words(heard), words(word));
    if wanted.is_empty() || heard.len() < wanted.len() {
        return false;
    }
    let close = |a: &str, b: &str| {
        let allowed = if b.chars().count() <= 3 { 1 } else { 2 };
        // The first letter has to be right, or nearly every word would do.
        a.chars().next() == b.chars().next() && distance(a, b) <= allowed
    };
    heard
        .windows(wanted.len())
        .any(|run| run.iter().zip(&wanted).all(|(h, w)| close(h, w)))
}

/// How many letters to change, add or remove to make `a` into `b`.
fn distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut previous = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let here = row[j + 1];
            row[j + 1] = (row[j + 1] + 1)
                .min(row[j] + 1)
                .min(previous + usize::from(ca != cb));
            previous = here;
        }
    }
    row[b.len()]
}

/// Listens in short clips until the wake word is heard (or `stop` is set). Only ever
/// local: needs whisper.cpp and a model.
pub fn wait_for_wake_word(settings: &Settings, stop: Arc<AtomicBool>) -> anyhow::Result<bool> {
    let model = settings
        .wake_model
        .clone()
        .or_else(|| settings.whisper_model.clone())
        .ok_or_else(|| {
            anyhow::anyhow!(
                "[voice] the wake word needs whisper.cpp: set whisper_model (or wake_model)"
            )
        })?;
    let word = settings.wake_word();
    while !stop.load(Ordering::Relaxed) {
        let path = clip(settings, 2.5)?;
        let heard = whisper(&model, &path, settings.language.as_deref());
        let _ = std::fs::remove_file(&path);
        if has_wake_word(&heard?, &word) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The OpenAI key and API address (from the providers' settings).
#[cfg(feature = "cloud")]
fn openai(config: &crate::config::Config) -> anyhow::Result<(String, String)> {
    let provider = crate::providers::registry::provider_config(config, "openai");
    let key = provider
        .api_key
        .clone()
        .filter(|k| !k.trim().is_empty())
        .or_else(|| provider.api_key_env.iter().find_map(|v| std::env::var(v).ok()))
        .or_else(|| std::env::var("OPENAI_API_KEY").ok())
        .map(|k| crate::secrets::resolve(&k))
        .filter(|k| !k.trim().is_empty())
        .ok_or_else(|| anyhow::anyhow!("voice through OpenAI needs an OpenAI key (or set [voice] listen/speak to a local one)"))?;
    let base = provider
        .base_url
        .clone()
        .unwrap_or_else(|| "https://api.openai.com/v1".into())
        .trim_end_matches('/')
        .to_owned();
    Ok((key, base))
}

/// What was said in `wav`.
pub async fn transcribe(
    settings: &Settings,
    config: &crate::config::Config,
    wav: &Path,
) -> anyhow::Result<String> {
    match settings.listener() {
        "whisper" => {
            let model = settings.whisper_model.clone().ok_or_else(|| {
                anyhow::anyhow!("[voice] listen = \"whisper\" needs whisper_model")
            })?;
            let (wav, language) = (wav.to_owned(), settings.language.clone());
            tokio::task::spawn_blocking(move || whisper(&model, &wav, language.as_deref())).await?
        }
        #[cfg(feature = "cloud")]
        "openai" => {
            let (key, base) = openai(config)?;
            let bytes = tokio::fs::read(wav).await?;
            let mut form = reqwest::multipart::Form::new()
                .text("model", "gpt-4o-mini-transcribe")
                .part(
                    "file",
                    reqwest::multipart::Part::bytes(bytes)
                        .file_name("speech.wav")
                        .mime_str("audio/wav")?,
                );
            if let Some(language) = settings.language.clone().filter(|l| !l.is_empty()) {
                form = form.text("language", language);
            }
            let response = crate::workspace::http_client()?
                .post(format!("{base}/audio/transcriptions"))
                .bearer_auth(key)
                .multipart(form)
                .timeout(Duration::from_secs(60))
                .send()
                .await?;
            let status = response.status();
            let body: serde_json::Value = response.json().await.unwrap_or_default();
            anyhow::ensure!(
                status.is_success(),
                "OpenAI transcription answered {status}: {}",
                body["error"]["message"]
            );
            Ok(body["text"].as_str().unwrap_or_default().trim().to_owned())
        }
        other => {
            let _ = config;
            anyhow::bail!(
                "[voice] listen = {other:?}: use whisper{}",
                if cfg!(feature = "cloud") {
                    " or openai"
                } else {
                    ""
                }
            )
        }
    }
}

/// Text fit to read aloud: no code, links or Markdown marks, and not too long.
pub fn spoken(markdown: &str) -> String {
    let mut out = String::new();
    let mut in_code = false;
    for line in markdown.lines() {
        if line.trim_start().starts_with("```") {
            if !in_code {
                out.push_str("(There's code on screen.) ");
            }
            in_code = !in_code;
            continue;
        }
        if in_code || line.trim_start().starts_with('|') {
            continue;
        }
        let line = line.trim_start_matches(['#', '>', '-', '*', ' ']);
        // [text](link) is read as its text.
        let mut text = String::new();
        let mut rest = line;
        while let Some(open) = rest.find('[') {
            match (rest[open..].find("]("), rest[open..].find(')')) {
                (Some(mid), Some(end)) if mid < end => {
                    text.push_str(&rest[..open]);
                    text.push_str(&rest[open + 1..open + mid]);
                    rest = &rest[open + end + 1..];
                }
                _ => break,
            }
        }
        text.push_str(rest);
        let text: String = text
            .chars()
            .filter(|c| !matches!(c, '*' | '_' | '`'))
            .collect();
        if !text.trim().is_empty() {
            out.push_str(text.trim());
            out.push(' ');
        }
    }
    let out = out.trim().to_owned();
    if out.chars().count() <= 1200 {
        return out;
    }
    // Long answers: the start, to the end of a sentence.
    let cut: String = out.chars().take(1200).collect();
    let end = cut.rfind(['.', '!', '?']).map_or(cut.len(), |i| i + 1);
    format!("{} The rest is on screen.", &cut[..end])
}

/// Speaking, stoppable: the player (and whatever makes the sound).
pub struct Speaking {
    child: Option<Child>,
    file: Option<PathBuf>,
}

impl Speaking {
    pub fn stop(&mut self) {
        if let Some(child) = &mut self.child {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.child = None;
    }

    /// Whether it's still talking.
    pub fn busy(&mut self) -> bool {
        matches!(self.child.as_mut().map(|c| c.try_wait()), Some(Ok(None)))
    }
}

impl Drop for Speaking {
    fn drop(&mut self) {
        self.stop();
        if let Some(file) = &self.file {
            let _ = std::fs::remove_file(file);
        }
    }
}

fn play(file: PathBuf) -> anyhow::Result<Speaking> {
    let child = Command::new("ffplay")
        .args(["-nodisp", "-autoexit", "-loglevel", "quiet"])
        .arg(&file)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| {
            anyhow::anyhow!("couldn't start ffplay to speak ({e}); is ffmpeg installed?")
        })?;
    Ok(Speaking {
        child: Some(child),
        file: Some(file),
    })
}

/// Says `text` aloud (already made fit with [`spoken`]); `None` when speech is off.
pub async fn speak(
    settings: &Settings,
    config: &crate::config::Config,
    text: &str,
) -> anyhow::Result<Option<Speaking>> {
    if text.trim().is_empty() {
        return Ok(None);
    }
    let voice = settings.voice.clone().filter(|v| !v.is_empty());
    match settings.speaker() {
        "off" => Ok(None),
        "say" => {
            let mut command = Command::new("say");
            if let Some(voice) = &voice {
                command.args(["-v", voice]);
            }
            let child = command.arg(text).stdin(Stdio::null()).spawn()?;
            Ok(Some(Speaking {
                child: Some(child),
                file: None,
            }))
        }
        "espeak" => {
            let mut command = Command::new("espeak-ng");
            if let Some(voice) = &voice {
                command.args(["-v", voice]);
            }
            let child = command
                .arg(text)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| {
                    anyhow::anyhow!("couldn't run espeak-ng ({e}); install it or set [voice] speak")
                })?;
            Ok(Some(Speaking {
                child: Some(child),
                file: None,
            }))
        }
        "piper" => {
            let model = voice.ok_or_else(|| {
                anyhow::anyhow!("[voice] speak = \"piper\" needs voice = <the .onnx model>")
            })?;
            let file = scratch("say");
            let (text, out) = (text.to_owned(), file.clone());
            tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
                let mut child = Command::new("piper")
                    .arg("--model")
                    .arg(expand(&model))
                    .arg("--output_file")
                    .arg(&out)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .map_err(|e| {
                        anyhow::anyhow!("couldn't run piper ({e}); install it or set [voice] speak")
                    })?;
                child
                    .stdin
                    .take()
                    .expect("piped")
                    .write_all(text.as_bytes())?;
                anyhow::ensure!(child.wait()?.success(), "piper failed");
                Ok(())
            })
            .await??;
            play(file).map(Some)
        }
        #[cfg(feature = "cloud")]
        "openai" => {
            let (key, base) = openai(config)?;
            let response = crate::workspace::http_client()?
                .post(format!("{base}/audio/speech"))
                .bearer_auth(key)
                .json(&serde_json::json!({
                    "model": "gpt-4o-mini-tts",
                    "voice": voice.unwrap_or_else(|| "alloy".into()),
                    "input": text,
                    "response_format": "mp3",
                }))
                .timeout(Duration::from_secs(60))
                .send()
                .await?;
            let status = response.status();
            anyhow::ensure!(
                status.is_success(),
                "OpenAI speech answered {status}: {}",
                response.text().await.unwrap_or_default()
            );
            let file = scratch("say").with_extension("mp3");
            tokio::fs::write(&file, response.bytes().await?).await?;
            play(file).map(Some)
        }
        other => {
            let _ = config;
            anyhow::bail!(
                "[voice] speak = {other:?}: use piper, espeak, say{} or off",
                if cfg!(feature = "cloud") {
                    ", openai"
                } else {
                    ""
                }
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffmpeg_lines_are_understood() {
        assert_eq!(
            parse_line("[silencedetect @ 0x5] silence_start: 2.41"),
            Some(Heard::SilenceStart(2.41))
        );
        assert_eq!(
            parse_line("[silencedetect @ 0x5] silence_end: 3.2 | silence_duration: 0.8"),
            Some(Heard::SilenceEnd)
        );
        assert_eq!(
            parse_line("size=      92KiB time=00:01:02.50 bitrate= 256.0kbits/s speed=1x"),
            Some(Heard::Progress(62.5))
        );
        assert_eq!(parse_line("Stream #0:0: Audio: pcm_s16le"), None);
    }

    #[test]
    fn recording_stops_after_speech_and_a_pause_or_long_quiet() {
        // Quiet at first, then speech, then a pause: stop, something was said.
        let mut ear = Ear::default();
        assert_eq!(ear.hear(Heard::SilenceStart(0.0), 8.0), None);
        assert_eq!(ear.hear(Heard::Progress(2.0), 8.0), None);
        assert_eq!(ear.hear(Heard::SilenceEnd, 8.0), None);
        assert_eq!(ear.hear(Heard::SilenceStart(4.5), 8.0), Some(true));
        // Nobody speaks: give up after the wait, nothing said.
        let mut ear = Ear::default();
        ear.hear(Heard::SilenceStart(0.1), 8.0);
        assert_eq!(ear.hear(Heard::Progress(8.5), 8.0), Some(false));
        // Speech from the very start, then a pause.
        let mut ear = Ear::default();
        assert_eq!(ear.hear(Heard::Progress(1.0), 8.0), None);
        assert_eq!(ear.hear(Heard::SilenceStart(2.0), 8.0), Some(true));
    }

    #[test]
    fn the_wake_word_is_heard_in_what_whisper_writes() {
        assert!(has_wake_word("Hey, MAGE! What's failing?", "hey mage"));
        assert!(has_wake_word(
            &clean_transcript("[MUSIC] hey mage (coughs)"),
            "Hey MAGE"
        ));
        // Misheard by a letter or two still counts; other words don't.
        assert!(has_wake_word("Hey, Madge, what the hell", "hey mage"));
        assert!(has_wake_word("Hey Made what files", "hey mage"));
        assert!(!has_wake_word("hey there, a track", "hey mage"));
        assert!(!has_wake_word("hey magenta", "hey mage"));
        assert!(!has_wake_word("hello world", "hey mage"));
        assert!(!has_wake_word("[BLANK_AUDIO]", "hey mage"));
        assert_eq!(clean_transcript(" [BLANK_AUDIO]\n"), "");
    }

    #[test]
    fn answers_are_read_without_markdown_or_code() {
        let text = "## Done\n\nI fixed **the test** in [`login.rs`](src/login.rs).\n\n```rust\nfn x() {}\n```\n\n- Run `cargo test`.";
        assert_eq!(
            spoken(text),
            "Done I fixed the test in login.rs. (There's code on screen.) Run cargo test."
        );
        let long = "A sentence that goes on. ".repeat(100);
        let said = spoken(&long);
        assert!(
            said.len() < 1300 && said.ends_with("The rest is on screen."),
            "{said}"
        );
    }

    /// The real thing on a recording standing in for the microphone:
    /// `MAGE_VOICE_TEST=<dir with said.wav (someone saying "hey mage" and a request)
    /// and ggml-tiny.en.bin> cargo test voice -- --ignored` (needs ffmpeg and
    /// whisper-cli).
    #[test]
    #[ignore]
    fn records_hears_the_wake_word_and_transcribes() {
        let dir = PathBuf::from(std::env::var("MAGE_VOICE_TEST").expect("MAGE_VOICE_TEST"));
        let settings = Settings {
            listen: Some("whisper".into()),
            whisper_model: Some(dir.join("ggml-tiny.en.bin").display().to_string()),
            input: Some(format!("wav:{}", dir.join("said.wav").display())),
            ..Default::default()
        };
        let stop = Arc::new(AtomicBool::new(false));
        assert!(wait_for_wake_word(&settings, stop).unwrap());
        let wav = record(
            &settings,
            Duration::from_secs(20),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap()
        .expect("speech");
        let config = crate::config::Config::default();
        let text = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(transcribe(&settings, &config, &wav))
            .unwrap();
        let _ = std::fs::remove_file(wav);
        assert!(text.to_lowercase().contains("project"), "{text}");
    }

    #[test]
    fn choices_follow_the_build_and_settings() {
        let local = Settings {
            whisper_model: Some("m.bin".into()),
            ..Default::default()
        };
        assert_eq!(local.listener(), "whisper");
        assert_eq!(
            Settings::default().listener(),
            if cfg!(feature = "cloud") {
                "openai"
            } else {
                "whisper"
            }
        );
        assert_eq!(
            Settings {
                speak: Some("off".into()),
                ..Default::default()
            }
            .speaker(),
            "off"
        );
        assert_eq!(
            Settings {
                input: Some("alsa:hw:1".into()),
                ..Default::default()
            }
            .input_args()
            .unwrap(),
            ["-f", "alsa", "-i", "hw:1"]
        );
        assert!(
            Settings {
                input: Some("nocolon".into()),
                ..Default::default()
            }
            .input_args()
            .is_err()
        );
    }
}

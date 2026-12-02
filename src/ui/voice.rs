//! Voice in the window. `ctrl-x v` (or the microphone on the prompt line) listens until
//! you pause and puts what you said in the prompt; pressing it again stops early.
//! `/voice on` is the hands-free assistant: it waits for the wake word, listens, sends
//! what it heard and reads the answer aloud, then waits again. "Speak replies" in
//! Settings reads every answer aloud. Esc stops the speech.

use super::view::MageView;
use gpui::{Context, Window};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// The longest one request may be.
const LONGEST: Duration = Duration::from_secs(60);

#[derive(Default)]
pub struct Voice {
    /// Set to stop the recording that's going.
    pub listening: Option<Arc<AtomicBool>>,
    /// Set to stop the assistant (`/voice on`).
    pub assistant: Option<Arc<AtomicBool>>,
    /// Read the next answer aloud (the assistant asked).
    pub speak_next: bool,
    /// What's speaking now.
    pub speaking: Option<crate::voice::Speaking>,
}

impl Voice {
    /// Whether it's busy with sound (so the assistant doesn't listen to itself).
    fn busy(&mut self) -> bool {
        self.listening.is_some() || self.speaking.as_mut().is_some_and(|s| s.busy())
    }
}

impl MageView {
    /// `ctrl-x v`: listen now, or stop listening.
    pub(super) fn listen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(stop) = &self.voice.listening {
            stop.store(true, Ordering::Relaxed);
            return;
        }
        self.listen_then(false, window, cx);
    }

    /// Records one request; `send` sends it (the assistant), else it goes in the prompt.
    fn listen_then(&mut self, send: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.stop_speaking();
        let stop = Arc::new(AtomicBool::new(false));
        self.voice.listening = Some(stop.clone());
        self.show_toast("Listening… (ctrl-x v stops)", false, cx);
        cx.notify();
        let (settings, config) = (self.ws.config.voice.clone(), self.ws.config.clone());
        let task = crate::runtime::spawn(async move {
            let recorded = {
                let settings = settings.clone();
                tokio::task::spawn_blocking(move || crate::voice::record(&settings, LONGEST, stop))
                    .await??
            };
            let Some(wav) = recorded else {
                return anyhow::Ok(None);
            };
            let text = crate::voice::transcribe(&settings, &config, &wav).await;
            let _ = std::fs::remove_file(&wav);
            text.map(Some)
        });
        cx.spawn_in(window, async move |this, cx| {
            let heard = task.await.map_err(anyhow::Error::from).and_then(|r| r);
            let _ = this.update_in(cx, |view, window, cx| {
                view.voice.listening = None;
                match heard {
                    Ok(Some(text)) if !text.trim().is_empty() => {
                        if send {
                            view.voice.speak_next = true;
                            view.submit_text(text, window, cx);
                        } else {
                            view.input.update(cx, |input, cx| {
                                let before = input.text().trim_end().to_owned();
                                let joined = if before.is_empty() {
                                    text
                                } else {
                                    format!("{before} {text}")
                                };
                                input.set_text(joined, cx);
                            });
                            view.focus_prompt(window, cx);
                        }
                    }
                    Ok(_) => view.show_toast("Didn't hear anything.", false, cx),
                    Err(error) => view.show_toast(format!("Voice: {error:#}"), true, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// `/voice on|off`: the hands-free assistant.
    pub(super) fn voice_command(
        &mut self,
        args: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let on = match args.trim() {
            "on" => true,
            "off" => false,
            _ => self.voice.assistant.is_none(),
        };
        if let Some(stop) = self.voice.assistant.take() {
            stop.store(true, Ordering::Relaxed);
        }
        if !on {
            self.show_toast("Voice assistant off.", false, cx);
            cx.notify();
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        self.voice.assistant = Some(stop.clone());
        let word = self.ws.config.voice.wake_word();
        self.show_toast(
            format!("Voice assistant on: say \"{word}\", then your request."),
            false,
            cx,
        );
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            while !stop.load(Ordering::Relaxed) {
                // Not while a turn runs or mage is talking: it would hear itself.
                let busy = this
                    .update(cx, |view, _| view.running.is_some() || view.voice.busy())
                    .unwrap_or(true);
                if busy {
                    cx.background_executor()
                        .timer(Duration::from_millis(300))
                        .await;
                    continue;
                }
                let Ok(settings) = this.update(cx, |view, _| view.ws.config.voice.clone()) else {
                    return;
                };
                let watching = stop.clone();
                let heard = crate::runtime::spawn(async move {
                    tokio::task::spawn_blocking(move || {
                        crate::voice::wait_for_wake_word(&settings, watching)
                    })
                    .await?
                })
                .await
                .map_err(anyhow::Error::from)
                .and_then(|r| r);
                match heard {
                    Ok(true) => {
                        let _ = this
                            .update_in(cx, |view, window, cx| view.listen_then(true, window, cx));
                        // Wait for that request to be heard before listening for the word again.
                        cx.background_executor()
                            .timer(Duration::from_millis(500))
                            .await;
                    }
                    Ok(false) => return,
                    Err(error) => {
                        let _ = this.update(cx, |view, cx| {
                            view.voice.assistant = None;
                            view.show_toast(
                                format!("Voice assistant stopped: {error:#}"),
                                true,
                                cx,
                            );
                            cx.notify();
                        });
                        return;
                    }
                }
            }
        })
        .detach();
    }

    /// After a turn: reads the answer aloud when asked to.
    pub(super) fn speak_answer(&mut self, cx: &mut Context<Self>) {
        let always = crate::state::State::load().speak_replies.unwrap_or(false);
        if !std::mem::take(&mut self.voice.speak_next) && !always {
            return;
        }
        let Some(text) = self
            .session
            .messages
            .iter()
            .rev()
            .find(|m| m.role == crate::providers::Role::Assistant && !m.text().is_empty())
            .map(|m| crate::voice::spoken(&m.text()))
        else {
            return;
        };
        let (settings, config) = (self.ws.config.voice.clone(), self.ws.config.clone());
        let task =
            crate::runtime::spawn(
                async move { crate::voice::speak(&settings, &config, &text).await },
            );
        cx.spawn(async move |this, cx| {
            let result = task.await.map_err(anyhow::Error::from).and_then(|r| r);
            let _ = this.update(cx, |view, cx| match result {
                Ok(speaking) => view.voice.speaking = speaking,
                Err(error) => view.show_toast(format!("Voice: {error:#}"), true, cx),
            });
        })
        .detach();
    }

    /// Stops reading aloud; whether anything was.
    pub(super) fn stop_speaking(&mut self) -> bool {
        match self.voice.speaking.take() {
            Some(mut speaking) => {
                let was = speaking.busy();
                speaking.stop();
                was
            }
            None => false,
        }
    }
}

//! The GPUI interface. It looks and behaves like opencode's terminal interface: a
//! home screen with the logo and prompt, a session screen with the transcript,
//! prompt and sidebar, and keyboard-driven dialogs.

mod attach;
mod extensions;
mod input;
#[cfg(feature = "kanban")]
mod kanban;
mod markdown;
mod memory;
mod picker;
mod providers;
pub mod render;
mod select;
mod settings;
mod settings_page;
mod stats;
mod terminal;
mod theme;
mod titlebar;
mod undo;
mod video;
mod view;
mod voice;
mod welcome;

use crate::workspace::{Selection, Workspace};
use gpui::{
    App, AppContext as _, Application, Bounds, KeyBinding, Pixels, TitlebarOptions, WindowBounds,
    WindowOptions, actions, px, size,
};

actions!(
    mage,
    [
        ModelPicker,
        EffortPicker,
        AgentPicker,
        SessionPicker,
        SkillPicker,
        Help,
        NewSession,
        Undo,
        Redo,
        ShowDiff,
        OpenSettings,
        ToggleSidebar,
        CycleAgent,
        CycleEffort,
        CycleRecentModel,
        Interrupt,
        ClearPrompt,
        CloseTabArmed,
        Quit,
        CopyLast,
        Listen,
        PageUp,
        PageDown,
        ScrollTop,
        ScrollBottom,
        Tab,
        NewTab,
        CloseTab,
        NextTab,
        PrevTab,
        SelectTab1,
        SelectTab2,
        SelectTab3,
        SelectTab4,
        SelectTab5,
        SelectTab6,
        SelectTab7,
        SelectTab8,
        SelectTab9,
        OpenRecent1,
        OpenRecent2,
        OpenRecent3,
        OpenRecent4,
        OpenRecent5,
        OpenEditor,
        StashPrompt,
        ToggleTerminal,
        ApproveOnce,
        ApproveSession,
        ApprovePartial,
        ApproveAlways,
        DenyApproval,
    ]
);

pub(crate) const KEYMAP: &[(&str, &str)] = &[
    ("ctrl-,", "Settings: providers, models and everything else"),
    ("ctrl-x m", "Switch model"),
    ("f2", "Cycle recent models"),
    ("ctrl-t", "Cycle reasoning effort"),
    ("tab / shift-tab", "Cycle agent (Build / Plan)"),
    ("ctrl-x a", "Switch agent"),
    ("ctrl-x n", "New session in this tab"),
    ("ctrl-x t", "New tab"),
    ("ctrl-x w", "Close tab"),
    ("ctrl-tab / ctrl-shift-tab", "Next / previous tab"),
    ("ctrl-x 1-9", "Go to tab 1-9"),
    ("ctrl-x l", "Sessions"),
    ("alt-1-5", "Open a recent session (start screen)"),
    ("ctrl-x k", "Skills"),
    ("ctrl-x b", "Toggle sidebar"),
    ("ctrl-x y", "Copy last response"),
    ("ctrl-x v", "Talk: say a prompt (again to stop)"),
    ("ctrl-x o", "Write the prompt in your editor ($EDITOR)"),
    ("ctrl-`", "Terminal pane: open, focus, hide"),
    (
        "ctrl-x s",
        "Stash the prompt (again on an empty prompt: get it back)",
    ),
    ("ctrl-x h", "Help"),
    ("esc esc", "Interrupt the running turn"),
    ("enter", "Send (queued while a turn runs)"),
    (
        "ctrl-enter",
        "Tell the running turn now (/btw); on an empty prompt, send what's queued",
    ),
    ("shift-enter / ctrl-j", "New line"),
    ("up / down", "Prompt history"),
    ("pageup / pagedown", "Scroll"),
    (
        "ctrl-c",
        "Copy the selected text; with none, clear the prompt",
    ),
    (
        "drag / double-click",
        "Select text (middle click pastes it into the prompt)",
    ),
    ("ctrl-d ctrl-d", "Close this tab"),
    ("ctrl-x q", "Quit"),
];

fn bind_keys(cx: &mut App) {
    input::bind_keys(cx);
    picker::bind_keys(cx);
    providers::bind_keys(cx);
    let ws = Some("Workspace");
    let prompt = Some("Prompt");
    cx.bind_keys([
        KeyBinding::new("ctrl-,", OpenSettings, ws),
        KeyBinding::new("ctrl-x u", Undo, ws),
        KeyBinding::new("ctrl-x r", Redo, ws),
        KeyBinding::new("ctrl-x d", ShowDiff, ws),
        KeyBinding::new("ctrl-x m", ModelPicker, ws),
        KeyBinding::new("ctrl-x e", EffortPicker, ws),
        KeyBinding::new("ctrl-x a", AgentPicker, ws),
        KeyBinding::new("ctrl-x l", SessionPicker, ws),
        KeyBinding::new("ctrl-x k", SkillPicker, ws),
        KeyBinding::new("ctrl-x h", Help, ws),
        KeyBinding::new("ctrl-x n", NewSession, ws),
        KeyBinding::new("ctrl-x t", NewTab, ws),
        KeyBinding::new("ctrl-x w", CloseTab, ws),
        KeyBinding::new("ctrl-tab", NextTab, ws),
        KeyBinding::new("ctrl-shift-tab", PrevTab, ws),
        KeyBinding::new("ctrl-x 1", SelectTab1, ws),
        KeyBinding::new("ctrl-x 2", SelectTab2, ws),
        KeyBinding::new("ctrl-x 3", SelectTab3, ws),
        KeyBinding::new("ctrl-x 4", SelectTab4, ws),
        KeyBinding::new("ctrl-x 5", SelectTab5, ws),
        KeyBinding::new("ctrl-x 6", SelectTab6, ws),
        KeyBinding::new("ctrl-x 7", SelectTab7, ws),
        KeyBinding::new("ctrl-x 8", SelectTab8, ws),
        KeyBinding::new("ctrl-x 9", SelectTab9, ws),
        KeyBinding::new("alt-1", OpenRecent1, ws),
        KeyBinding::new("alt-2", OpenRecent2, ws),
        KeyBinding::new("alt-3", OpenRecent3, ws),
        KeyBinding::new("alt-4", OpenRecent4, ws),
        KeyBinding::new("alt-5", OpenRecent5, ws),
        KeyBinding::new("ctrl-x b", ToggleSidebar, ws),
        KeyBinding::new("ctrl-x y", CopyLast, ws),
        KeyBinding::new("ctrl-x v", Listen, ws),
        KeyBinding::new("ctrl-x q", Quit, ws),
        KeyBinding::new("ctrl-x o", OpenEditor, ws),
        KeyBinding::new("ctrl-x s", StashPrompt, ws),
        KeyBinding::new("ctrl-`", ToggleTerminal, ws),
        // The same key with shift held, as the hint at the bottom shows it.
        KeyBinding::new("ctrl-~", ToggleTerminal, ws),
        KeyBinding::new("ctrl-x `", ToggleTerminal, ws),
        KeyBinding::new("ctrl-t", CycleEffort, ws),
        KeyBinding::new("f2", CycleRecentModel, ws),
        KeyBinding::new("shift-tab", CycleAgent, ws),
        KeyBinding::new("tab", Tab, prompt),
        KeyBinding::new("escape", Interrupt, ws),
        KeyBinding::new("ctrl-c", ClearPrompt, ws),
        KeyBinding::new("ctrl-d", CloseTabArmed, ws),
        KeyBinding::new("pageup", PageUp, ws),
        KeyBinding::new("pagedown", PageDown, ws),
        KeyBinding::new("ctrl-g", ScrollTop, ws),
        KeyBinding::new("ctrl-alt-g", ScrollBottom, ws),
        // The approval card, when it has focus.
        KeyBinding::new("y", ApproveOnce, Some("Approval")),
        KeyBinding::new("enter", ApproveOnce, Some("Approval")),
        KeyBinding::new("a", ApproveSession, Some("Approval")),
        KeyBinding::new("p", ApprovePartial, Some("Approval")),
        KeyBinding::new("shift-a", ApproveAlways, Some("Approval")),
        KeyBinding::new("n", DenyApproval, Some("Approval")),
        KeyBinding::new("escape", DenyApproval, Some("Approval")),
    ]);
    // In the terminal these keys are the shell's, not mage's.
    let terminal = Some("Terminal");
    cx.bind_keys(
        [
            "escape",
            "ctrl-c",
            "ctrl-d",
            "tab",
            "shift-tab",
            "ctrl-t",
            "pageup",
            "pagedown",
            "ctrl-g",
            "ctrl-alt-g",
            "ctrl-p",
            "f2",
            "ctrl-enter",
            "alt-1",
            "alt-2",
            "alt-3",
            "alt-4",
            "alt-5",
            "ctrl-,",
        ]
        .map(|key| KeyBinding::new(key, gpui::NoAction, terminal)),
    );
    load_user_keybindings(cx);
}

/// `~/.config/mage/keybindings.toml` overrides any binding:
///
/// ```toml
/// "ctrl-y" = "CopyLast"                                # an action by name
/// "ctrl-g" = "none"                                    # unbind a key
/// "space" = { action = "ApproveOnce", context = "Approval" }
/// ```
fn load_user_keybindings(cx: &mut App) {
    let Some(path) = crate::config::global_dir().map(|d| d.join("keybindings.toml")) else {
        return;
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return;
    };
    let table: toml::Table = match text.parse() {
        Ok(table) => table,
        Err(error) => {
            eprintln!("warning: {}: {error}", path.display());
            return;
        }
    };
    let mut bindings = Vec::new();
    for (keys, value) in table {
        let (name, context) = match &value {
            toml::Value::String(name) => (name.clone(), Some("Workspace".to_owned())),
            toml::Value::Table(t) => (
                t.get("action")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_owned(),
                t.get("context").and_then(|v| v.as_str()).map(str::to_owned),
            ),
            _ => continue,
        };
        let action: Box<dyn gpui::Action> = if name == "none" {
            Box::new(gpui::NoAction)
        } else {
            let full = if name.contains("::") {
                name.clone()
            } else {
                format!("mage::{name}")
            };
            match cx.build_action(&full, None) {
                Ok(action) => action,
                Err(error) => {
                    eprintln!("warning: {}: {keys}: {error}", path.display());
                    continue;
                }
            }
        };
        let predicate = context
            .as_deref()
            .and_then(|c| gpui::KeyBindingContextPredicate::parse(c).ok())
            .map(std::rc::Rc::new);
        match KeyBinding::load(
            &keys,
            action,
            predicate,
            false,
            None,
            cx.keyboard_mapper().as_ref(),
        ) {
            Ok(binding) => bindings.push(binding),
            Err(error) => eprintln!("warning: {}: {keys}: {error}", path.display()),
        }
    }
    cx.bind_keys(bindings);
}

/// The smallest the window can be resized to.
/// The smallest the window can be made: small enough to share a small screen.
const MIN_WIDTH: Pixels = px(560.);
const MIN_HEIGHT: Pixels = px(400.);
/// The smallest a new window opens at.
const OPEN_WIDTH: Pixels = px(900.);
const OPEN_HEIGHT: Pixels = px(750.);

/// Opens the window and runs until it closes.
pub fn run(
    workspace: Workspace,
    selection: Selection,
    prompt: Option<String>,
    session: Option<String>,
) {
    // Start the async runtime before the window, on its own threads.
    crate::runtime::get();
    theme::init_palette(workspace.config.theme.as_deref());
    Application::new().run(move |cx: &mut App| {
        theme::init_font(cx);
        bind_keys(cx);
        cx.on_action(|_: &Quit, cx| cx.quit());

        let title = format!("mage — {}", workspace.short_cwd());
        // Wide and not too tall, like a terminal: a share of the screen, within limits.
        let screen = cx
            .primary_display()
            .map(|d| d.bounds().size)
            .unwrap_or(size(px(1920.), px(1080.)));
        let default_size = size(
            (screen.width * 0.6).clamp(OPEN_WIDTH, px(1280.)),
            (screen.height * 0.6).clamp(OPEN_HEIGHT, px(900.)),
        );
        // The size the window had last time, kept within the screen.
        let remembered = crate::state::State::load();
        let window_size = match (remembered.window_width, remembered.window_height) {
            (Some(w), Some(h)) => size(
                px(w).clamp(MIN_WIDTH, screen.width.max(MIN_WIDTH)),
                px(h).clamp(MIN_HEIGHT, screen.height.max(MIN_HEIGHT)),
            ),
            _ => default_size,
        };
        let bounds = Bounds::centered(None, window_size, cx);
        let window_bounds = if remembered.window_maximized {
            WindowBounds::Maximized(bounds)
        } else {
            WindowBounds::Windowed(bounds)
        };
        let window = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(window_bounds),
                    window_min_size: Some(size(MIN_WIDTH, MIN_HEIGHT)),
                    // mage draws its own title bar (ui/titlebar.rs).
                    titlebar: Some(TitlebarOptions {
                        title: Some(title.into()),
                        appears_transparent: true,
                        traffic_light_position: Some(gpui::point(px(12.), px(12.))),
                    }),
                    window_decorations: Some(gpui::WindowDecorations::Client),
                    app_id: Some("mage".into()),
                    ..Default::default()
                },
                move |window, cx| {
                    cx.new(|cx| {
                        view::MageView::new(workspace, selection, prompt, session, window, cx)
                    })
                },
            )
            .expect("could not open the window");
        let _ = window.update(cx, |view, window, cx| view.focus_prompt(window, cx));
        cx.on_window_closed(|cx| cx.quit()).detach();
        // However mage quits: save every tab, remember which were open, and wait
        // for the database writes to land.
        cx.on_app_quit(move |cx| {
            let _ = window.update(cx, |view, _, cx| view.before_quit(cx));
            crate::browser::shut_down();
            for error in crate::store::get().flush() {
                eprintln!("warning: could not save: {error}");
            }
            async {}
        })
        .detach();
        cx.activate(true);
    });
}

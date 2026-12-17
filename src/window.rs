//! The app's own window, showing the page in the system's web view, with its menu and file dialogs

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};

use muda::accelerator::{Accelerator, CMD_OR_CTRL, Code, Modifiers};
use muda::{Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::window::WindowBuilder;
use wry::WebViewBuilder;

use crate::app::{App, Ask, KIND, Window};

/// What's asked of the window's thread by the others
enum Wish {
    /// A file, from a folder and a name to start from; answered with the one chosen
    Pick(Ask, PathBuf, String, Sender<Option<PathBuf>>),
    Title(String),
    /// Something chosen from the menu, which the page does
    Menu(String),
}

/// For checking it without anything coming up on the screen: no window's shown, and this is the
/// file any dialog answers with
fn hidden() -> Option<PathBuf> {
    std::env::var_os("LAMBDASTAFF_HIDDEN").map(PathBuf::from)
}

struct Link(Mutex<EventLoopProxy<Wish>>);

impl Link {
    fn send(&self, wish: Wish) -> bool {
        self.0.lock().unwrap().send_event(wish).is_ok()
    }
}

impl Window for Link {
    fn pick(&self, what: Ask, dir: &Path, name: &str) -> Option<PathBuf> {
        let (reply, chosen) = channel();
        self.send(Wish::Pick(what, dir.into(), name.into(), reply));
        chosen.recv().ok().flatten()
    }

    fn named(&self, path: &Path) {
        if hidden().is_none() {
            crate::remember(path);
        }
        self.send(Wish::Title(title(path)));
    }
}

fn title(path: &Path) -> String {
    format!("{} - LambdaStaff", path.file_stem().unwrap_or_default().to_string_lossy())
}

/// The menu. No Edit menu: its Cmd+C, V and Z would be taken from the score.
fn menu() -> Result<Menu, muda::Error> {
    let app = Submenu::new("LambdaStaff", true);
    app.append_items(&[
        &PredefinedMenuItem::about(None, None),
        &PredefinedMenuItem::separator(),
        &PredefinedMenuItem::hide(None),
        &PredefinedMenuItem::separator(),
        &PredefinedMenuItem::quit(None),
    ])?;
    let item = |id: &str, text: &str, with: Modifiers, key: Code| {
        MenuItem::with_id(id, text, true, Some(Accelerator::new(with, key)))
    };
    let file = Submenu::new("File", true);
    // (The ids are the page's: `file` in web/app.js)
    file.append_items(&[
        &item("new", "New", CMD_OR_CTRL, Code::KeyN),
        &item("open", "Open…", CMD_OR_CTRL, Code::KeyO),
        &PredefinedMenuItem::separator(),
        &item("save", "Save", CMD_OR_CTRL, Code::KeyS),
        &item("save_as", "Save As…", CMD_OR_CTRL | Modifiers::SHIFT, Code::KeyS),
        &PredefinedMenuItem::separator(),
        &item("export", "Export .song…", CMD_OR_CTRL, Code::KeyE),
    ])?;
    let menu = Menu::new();
    menu.append_items(&[&app, &file])?;
    Ok(menu)
}

/// Runs until the window's closed, and then the app's over
pub fn run(url: &str, app: &Arc<App>, path: &Path) -> Result<(), String> {
    let events = EventLoopBuilder::<Wish>::with_user_event().build();
    let link = || Link(Mutex::new(events.create_proxy()));
    let window = WindowBuilder::new()
        .with_title(title(path))
        .with_inner_size(LogicalSize::new(1440.0, 900.0))
        .with_visible(hidden().is_none())
        .build(&events)
        .map_err(|e| format!("couldn't open a window: {e}"))?;
    let _ = app.window.set(Box::new(link()));
    if hidden().is_none() {
        crate::remember(path);
    }

    let menu = menu().map_err(|e| format!("couldn't make the menu: {e}"))?;
    #[cfg(target_os = "macos")]
    menu.init_for_nsapp();
    #[cfg(windows)]
    {
        use tao::platform::windows::WindowExtWindows;
        // (The window's handle is good for as long as it is, which is as long as the menu)
        unsafe { menu.init_for_hwnd(window.hwnd() as _) }.map_err(|e| format!("couldn't show the menu: {e}"))?;
    }
    let chosen = link();
    MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
        chosen.send(Wish::Menu(e.id.0));
    })));

    let here = url.to_string();
    let view = WebViewBuilder::new()
        .with_url(url)
        // Nothing but the app's own page is shown in it
        .with_navigation_handler(move |to| to.starts_with(&here))
        .build(&window)
        .map_err(|e| format!("couldn't show the page: {e}"))?;

    events.run(move |event, _, flow| {
        // (Kept for as long as the window is)
        let _ = &menu;
        *flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => *flow = ControlFlow::Exit,
            Event::UserEvent(Wish::Title(title)) => window.set_title(&title),
            Event::UserEvent(Wish::Menu(id)) => {
                let _ = view.evaluate_script(&format!("file({id:?})"));
            }
            Event::UserEvent(Wish::Pick(what, dir, name, reply)) => {
                let chosen = hidden().or_else(|| {
                    let mut ask = rfd::FileDialog::new().set_parent(&window);
                    if let Ok(dir) = std::path::absolute(&dir) {
                        ask = ask.set_directory(dir);
                    }
                    match what {
                        Ask::Open => ask.add_filter("LambdaStaff score", &[KIND]).pick_file(),
                        Ask::SaveAs => ask
                            .add_filter("LambdaStaff score", &[KIND])
                            .set_file_name(format!("{name}.{KIND}"))
                            .save_file(),
                        Ask::Export => {
                            ask.add_filter("Song", &["song"]).set_file_name(format!("{name}.song")).save_file()
                        }
                    }
                });
                let _ = reply.send(chosen);
            }
            _ => {}
        }
    })
}

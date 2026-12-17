//! The app's own window, showing the page in the system's web view

use muda::{Menu, PredefinedMenuItem, Submenu};
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoop};
use tao::window::WindowBuilder;
use wry::WebViewBuilder;

/// Runs until the window's closed, and then the app's over
pub fn run(url: &str) -> Result<(), String> {
    let events = EventLoop::new();
    // (LAMBDASTAFF_HIDDEN: for checking it without a window coming up)
    let window = WindowBuilder::new()
        .with_title("LambdaStaff")
        .with_inner_size(LogicalSize::new(1440.0, 900.0))
        .with_visible(std::env::var_os("LAMBDASTAFF_HIDDEN").is_none())
        .build(&events)
        .map_err(|e| format!("couldn't open a window: {e}"))?;

    // No Edit menu: its Cmd+C, V and Z would be taken from the score
    let menu = Menu::new();
    let app = Submenu::new("LambdaStaff", true);
    app.append_items(&[
        &PredefinedMenuItem::about(None, None),
        &PredefinedMenuItem::separator(),
        &PredefinedMenuItem::hide(None),
        &PredefinedMenuItem::separator(),
        &PredefinedMenuItem::quit(None),
    ])
    .and_then(|_| menu.append(&app))
    .map_err(|e| format!("couldn't make the menu: {e}"))?;
    #[cfg(target_os = "macos")]
    menu.init_for_nsapp();

    let here = url.to_string();
    let view = WebViewBuilder::new()
        .with_url(url)
        // Nothing but the app's own page is shown in it
        .with_navigation_handler(move |to| to.starts_with(&here))
        .build(&window)
        .map_err(|e| format!("couldn't show the page: {e}"))?;

    events.run(move |event, _, flow| {
        // (Kept for as long as the window is)
        let _ = (&view, &menu);
        *flow = ControlFlow::Wait;
        if let Event::WindowEvent { event: WindowEvent::CloseRequested, .. } = event {
            *flow = ControlFlow::Exit;
        }
    })
}

//! The window's life around the editor: showing and hiding it, its
//! geometry. Closing hides the window; the app keeps processing until it is
//! quit by a signal.

use std::rc::Rc;

use slint::ComponentHandle;
use slint::winit_030::WinitWindowAccessor;

use oxitone_core::WindowState;

use super::{App, MainWindow};

impl App {
    pub(super) fn bind_shell(self: &Rc<Self>, window: &MainWindow) {
        let weak = Rc::downgrade(self);
        window.window().on_close_requested(move || {
            if let Some(app) = weak.upgrade() {
                app.before_hide();
            }
            slint::CloseRequestResponse::HideWindow
        });
    }

    // ---- window ---------------------------------------------------------

    pub(super) fn is_window_shown(&self) -> bool {
        self.window
            .upgrade()
            .is_some_and(|window| window.window().is_visible())
    }

    /// Shows the window, or raises it if it is already shown.
    pub(super) fn show_window(&self) {
        self.with_window(|window| {
            let window = window.window();
            if window.is_visible() {
                // Slint has no raise call; winit's asks the window manager.
                window.with_winit_window(|winit| {
                    winit.set_minimized(false);
                    winit.focus_window();
                });
                return;
            }
            if let Err(e) = window.show() {
                log::error!("cannot show the window: {e}");
            }
        });
    }

    /// Saves the geometry while the window still has it.
    fn before_hide(&self) {
        self.with_window(|window| self.save_geometry(window));
    }

    // ---- geometry -------------------------------------------------------

    pub(super) fn restore_geometry(&self, window: &MainWindow) {
        let Some(geometry) = self.model.borrow().state.window else {
            return;
        };
        window
            .window()
            .set_size(slint::LogicalSize::new(geometry.width, geometry.height));
        window.window().set_maximized(geometry.maximized);
    }

    pub(super) fn save_geometry(&self, window: &MainWindow) {
        let maximized = window.window().is_maximized();
        let size = window
            .window()
            .size()
            .to_logical(window.window().scale_factor());
        {
            let mut model = self.model.borrow_mut();
            let previous = model.state.window;
            // A maximized window's size is the screen's; keep the size it
            // returns to.
            let (width, height) = match (maximized, previous) {
                (true, Some(p)) => (p.width, p.height),
                _ => (size.width, size.height),
            };
            let geometry = WindowState {
                width,
                height,
                maximized,
            };
            if previous == Some(geometry) {
                return;
            }
            model.state.window = Some(geometry);
        }
        self.save_state();
    }
}

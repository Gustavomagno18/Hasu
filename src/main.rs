//! Hasu: interfaz gráfica GTK4/libadwaita para ani-cli-mx.

mod window;

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use hasu::APP_ID;
use window::MainWindow;

fn main() -> glib::ExitCode {
    let app = adw::Application::builder().application_id(APP_ID).build();
    // La ventana principal; las acciones de la aplicación y el cierre la usan.
    let main_window: Rc<RefCell<Option<Rc<MainWindow>>>> = Rc::new(RefCell::new(None));

    {
        let holder = Rc::clone(&main_window);
        app.connect_activate(move |app| {
            let existing = holder.borrow().clone();
            let win = match existing {
                Some(w) => w,
                None => {
                    let w = MainWindow::new(app);
                    *holder.borrow_mut() = Some(Rc::clone(&w));
                    w
                }
            };
            win.present();
        });
    }
    {
        let holder = Rc::clone(&main_window);
        app.connect_shutdown(move |_| {
            // Termina ani-cli-mx (y con él el reproductor) al cerrar la app y
            // espera a que lo haga; si ignora la señal, lo fuerza.
            if let Some(w) = holder.borrow_mut().take() {
                w.shutdown();
            }
        });
    }

    let on_log = {
        let holder = Rc::clone(&main_window);
        move |_: &adw::Application, _: &gio::SimpleAction, _: Option<&glib::Variant>| {
            if let Some(w) = holder.borrow().clone() {
                w.show_log();
            }
        }
    };
    let on_github = {
        let holder = Rc::clone(&main_window);
        move |_: &adw::Application, _: &gio::SimpleAction, _: Option<&glib::Variant>| {
            if let Some(w) = holder.borrow().clone() {
                w.open_project();
            }
        }
    };
    let on_about = {
        let holder = Rc::clone(&main_window);
        move |_: &adw::Application, _: &gio::SimpleAction, _: Option<&glib::Variant>| {
            if let Some(w) = holder.borrow().clone() {
                w.show_about();
            }
        }
    };
    app.add_action_entries([
        gio::ActionEntry::builder("log").activate(on_log).build(),
        gio::ActionEntry::builder("github").activate(on_github).build(),
        gio::ActionEntry::builder("about").activate(on_about).build(),
        gio::ActionEntry::builder("quit")
            .activate(|app: &adw::Application, _, _| app.quit())
            .build(),
    ]);
    app.set_accels_for_action("app.quit", &["<Control>q"]);

    // SIGTERM / SIGINT (kill, cierre de sesión, Ctrl+C): salir con normalidad para
    // terminar ani-cli-mx y borrar los archivos temporales en vez de dejarlos huérfanos.
    for sig in [libc::SIGTERM, libc::SIGINT] {
        let app = app.clone();
        glib::unix_signal_add_local(sig, move || {
            app.quit();
            glib::ControlFlow::Break
        });
    }

    app.run()
}

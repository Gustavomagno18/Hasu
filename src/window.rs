//! Ventana principal y pantallas de menú.
//!
//! Los widgets de GTK no son `Send`, así que todo vive en el hilo principal.
//! El backend (hilos de `std`) envía eventos por un canal y aquí se consumen
//! con `glib::spawn_future_local`.
//!
//! Los cierres de señales guardan referencias débiles (`Weak`) para no crear
//! ciclos que mantengan vivas las páginas ya descartadas.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::{gio, glib};
use std::time::Duration;

use hasu::backend::{self, Event, Kind, Menu, Row, Session};
use hasu::covers;
use hasu::history;
use hasu::popular;
use hasu::labels::{episode_title, result_title};
use hasu::settings::{self, Settings};
use hasu::{APP_ID, APP_NAME, VERSION};

const PROJECT_URL: &str = "https://github.com/Gustavomagno18/Hasu";
const ANI_CLI_MX_URL: &str = "https://github.com/Gildedboy/ani-cli-mx";
/// Recursos embebidos (icono de GitHub). Se regeneran con `data/build-resources.sh`.
const RESOURCES: &[u8] = include_bytes!("../data/hasu.gresource");
const RESOURCE_ICONS: &str = "/io/github/Gustavomagno18/Hasu/icons";

const MEDIA: [(&str, &str); 4] = [
    ("Anime", "anime"),
    ("Películas", "movie"),
    ("Series", "series"),
    ("Doramas", "dorama"),
];
const SOURCES: [(&str, Option<&str>); 5] = [
    ("Automática", None),
    ("JKAnime", Some("jkanime")),
    ("AnimeAV1", Some("animeav1")),
    ("AniDB", Some("anidb")),
    ("AnimeX", Some("animex")),
];
const QUALITY: [(&str, Option<&str>); 4] = [
    ("Automática", None),
    ("1080p", Some("1080p")),
    ("720p", Some("720p")),
    ("480p", Some("480p")),
];

fn page_title(kind: &Kind) -> &'static str {
    match kind {
        Kind::Results => "Resultados",
        Kind::Episodes => "Episodios",
        Kind::Player => "Reproduciendo",
        Kind::History => "Continuar viendo",
        Kind::Source => "Fuente",
        Kind::Generic(p) if p.starts_with("tipo de contenido") => "Tipo de contenido",
        Kind::Generic(p) if p.starts_with("buscar ") => "Buscar",
        Kind::Generic(_) => "Elegir",
    }
}

fn string_list<T>(items: &[(&str, T)]) -> gtk::StringList {
    let names: Vec<&str> = items.iter().map(|(n, _)| *n).collect();
    gtk::StringList::new(&names)
}

// ---------------------------------------------------------------------------
// Pantalla de menú
// ---------------------------------------------------------------------------

/// Una pantalla que muestra un menú de ani-cli-mx (o su estado de carga).
struct MenuPage {
    page: adw::NavigationPage,
    kind: Kind,
    stack: gtk::Stack,
    spinner: gtk::Spinner,
    status: gtk::Label,
    prompt_label: gtk::Label,
    prompt_entry: gtk::SearchEntry,
    info: gtk::Label,
    search: gtk::SearchEntry,
    listbox: gtk::ListBox,
    menu: RefCell<Option<Rc<Menu>>>,
    /// Filas mostradas, en el mismo orden que el `listbox`.
    rows: RefCell<Vec<Row>>,
    /// Portadas de cada fila; GTK vive exclusivamente en el hilo principal.
    cover_widgets: RefCell<Vec<(gtk::Picture, gtk::Image)>>,
    cover_generation: Cell<u64>,
    show_covers: bool,
    window: Weak<MainWindow>,
    /// Filas visibles (las quitadas de «Continuar viendo» se ocultan, no se
    /// eliminan, para que los índices de `rows` y del `listbox` sigan alineados).
    remaining: Cell<usize>,
}

impl MenuPage {
    fn new(window: Weak<MainWindow>, kind: Kind, show_covers: bool) -> Rc<MenuPage> {
        let window_weak = window.clone();
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&adw::HeaderBar::new());
        let stack = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::Crossfade)
            .build();
        toolbar.set_content(Some(&stack));
        let page = adw::NavigationPage::builder()
            .title(page_title(&kind))
            .child(&toolbar)
            .build();

        // carga
        let loading = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(18)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .margin_start(24)
            .margin_end(24)
            .build();
        let spinner = gtk::Spinner::builder().width_request(42).height_request(42).build();
        let status = gtk::Label::builder()
            .label("Cargando…")
            .wrap(true)
            .justify(gtk::Justification::Center)
            .css_classes(["dim-label"])
            .max_width_chars(48)
            .build();
        let cancel = gtk::Button::builder()
            .label("Cancelar")
            .halign(gtk::Align::Center)
            .css_classes(["pill"])
            .build();
        cancel.connect_clicked(move |_| {
            if let Some(w) = window.upgrade() {
                w.cancel_session();
            }
        });
        loading.append(&spinner);
        loading.append(&status);
        loading.append(&cancel);
        stack.add_named(&loading, Some("loading"));

        // historial vacío tras quitar todas las entradas
        let empty = adw::StatusPage::builder()
            .icon_name("folder-symbolic")
            .title("Nada pendiente")
            .description("Ya no hay nada en «Continuar viendo».")
            .build();
        stack.add_named(&empty, Some("empty"));

        // entrada de texto cuando ani-cli-mx pide un texto libre (ej. Buscar anime)
        let prompt_label = gtk::Label::builder()
            .label("Buscar")
            .wrap(true)
            .justify(gtk::Justification::Center)
            .css_classes(["title-2"])
            .build();
        let prompt_entry = gtk::SearchEntry::builder()
            .placeholder_text("Escribe qué quieres buscar…")
            .hexpand(true)
            .build();
        let prompt_button = gtk::Button::builder()
            .label("Buscar")
            .halign(gtk::Align::Center)
            .css_classes(["suggested-action", "pill"])
            .build();
        let prompt_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(16)
            .valign(gtk::Align::Center)
            .margin_start(18)
            .margin_end(18)
            .build();
        prompt_box.append(&prompt_label);
        prompt_box.append(&prompt_entry);
        prompt_box.append(&prompt_button);
        let prompt_clamp = adw::Clamp::builder()
            .maximum_size(460)
            .child(&prompt_box)
            .build();
        stack.add_named(&prompt_clamp, Some("prompt"));

        // lista
        let list_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let info = gtk::Label::builder()
            .wrap(true)
            .xalign(0.0)
            .margin_top(12)
            .margin_start(18)
            .margin_end(18)
            .css_classes(["dim-label"])
            .visible(false)
            .build();
        let search = gtk::SearchEntry::builder()
            .placeholder_text("Filtrar…")
            .margin_top(12)
            .margin_start(18)
            .margin_end(18)
            .visible(false)
            .build();
        let listbox = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        {
            let lb = listbox.downgrade();
            search.connect_search_changed(move |_| {
                if let Some(lb) = lb.upgrade() {
                    lb.invalidate_filter();
                }
            });
            let search_w = search.downgrade();
            listbox.set_filter_func(move |row| {
                let Some(search) = search_w.upgrade() else { return true };
                let q = search.text().trim().to_lowercase();
                if q.is_empty() {
                    return true;
                }
                match row.downcast_ref::<adw::ActionRow>() {
                    Some(r) => {
                        let hay = format!("{} {}", r.title(), r.subtitle().unwrap_or_default());
                        hay.to_lowercase().contains(&q)
                    }
                    None => true,
                }
            });
        }
        let clamp = adw::Clamp::builder()
            .maximum_size(720)
            .margin_top(12)
            .margin_bottom(18)
            .margin_start(12)
            .margin_end(12)
            .valign(gtk::Align::Start)
            .child(&listbox)
            .build();
        let scroller = gtk::ScrolledWindow::builder()
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&clamp)
            .build();
        list_box.append(&info);
        list_box.append(&search);
        list_box.append(&scroller);
        stack.add_named(&list_box, Some("list"));

        let this = Rc::new(MenuPage {
            page,
            kind,
            stack,
            spinner,
            status,
            prompt_label,
            prompt_entry,
            info,
            search,
            listbox,
            menu: RefCell::new(None),
            rows: RefCell::new(Vec::new()),
            cover_widgets: RefCell::new(Vec::new()),
            cover_generation: Cell::new(0),
            show_covers,
            window: window_weak,
            remaining: Cell::new(0),
        });
        {
            let weak = Rc::downgrade(&this);
            this.listbox.connect_row_activated(move |_, row| {
                if let Some(p) = weak.upgrade() {
                    p.activated(row.index());
                }
            });
        }
        {
            let weak = Rc::downgrade(&this);
            this.prompt_entry.connect_activate(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.submit_prompt();
                }
            });
            let weak = Rc::downgrade(&this);
            prompt_button.connect_clicked(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.submit_prompt();
                }
            });
        }
        this.set_loading("Buscando…");
        this
    }

    // -- estados -----------------------------------------------------------
    fn set_loading(&self, text: &str) {
        // Si quedaba un menú sin responder, al soltarlo se cancela.
        self.menu.replace(None);
        self.status.set_label(text);
        self.spinner.start();
        self.stack.set_visible_child_name("loading");
        // mientras ani-cli-mx trabaja no hay nada que cancelar con «atrás»
        self.page.set_can_pop(false);
    }

    fn update_status(&self, text: &str) {
        if self.stack.visible_child_name().as_deref() == Some("loading") {
            self.status.set_label(text);
        }
    }

    fn set_menu(self: &Rc<Self>, menu: Menu) {
        let menu = Rc::new(menu);
        self.spinner.stop();
        self.cover_generation.set(self.cover_generation.get().wrapping_add(1));
        self.cover_widgets.borrow_mut().clear();
        while let Some(row) = self.listbox.first_child() {
            self.listbox.remove(&row);
        }

        if menu.rows.is_empty() {
            let label = menu.prompt.trim_end_matches([':', ' ']);
            self.prompt_label
                .set_label(if label.is_empty() { "Buscar" } else { label });
            self.prompt_entry.set_text("");
            self.rows.replace(Vec::new());
            self.remaining.set(0);
            self.menu.replace(Some(menu));
            self.stack.set_visible_child_name("prompt");
            self.page.set_can_pop(true);
            self.prompt_entry.grab_focus();
            return;
        }

        let rows: Vec<Row> = menu.rows.iter().filter(|r| !r.is_nav()).cloned().collect();
        self.search.set_text("");
        self.search.set_visible(rows.len() > 12);
        let is_player = self.kind == Kind::Player;
        self.info.set_visible(is_player);
        if is_player {
            self.info.set_label(menu.prompt.trim_end_matches(['.', ' ']));
        }

        let can_show_covers = self.show_covers
            && matches!(self.kind, Kind::Results | Kind::History);
        let mut cover_titles = Vec::with_capacity(rows.len());
        for (position, r) in rows.iter().enumerate() {
            let (title, subtitle) = match self.kind {
                Kind::Results | Kind::History => result_title(&r.label),
                Kind::Episodes => episode_title(&r.label),
                _ => (r.label.clone(), String::new()),
            };
            let is_anime_entry = match self.kind {
                Kind::Results => true,
                // El historial de ani-cli-mx puede mezclar anime y PelisPlusHD.
                // Solo buscamos carátulas cuando la etiqueta identifica una
                // fuente de anime; así no confundimos películas o doramas.
                Kind::History => ["animeav1", "jkanime", "anidb", "animex"]
                    .iter()
                    .any(|source| subtitle.to_lowercase().contains(source)),
                _ => false,
            };
            cover_titles.push(if is_anime_entry { title } else { String::new() });
            self.listbox.append(&self.make_row(r, can_show_covers, position));
        }
        self.remaining.set(rows.len());
        self.rows.replace(rows);
        self.menu.replace(Some(menu));
        self.stack.set_visible_child_name("list");
        self.page.set_can_pop(true);

        if can_show_covers {
            self.load_covers(cover_titles);
        }
    }

    fn make_row(self: &Rc<Self>, r: &Row, with_cover: bool, position: usize) -> adw::ActionRow {
        let (title, subtitle) = match self.kind {
            Kind::Results | Kind::History => result_title(&r.label),
            Kind::Episodes => episode_title(&r.label),
            _ => (r.label.clone(), String::new()),
        };
        let row = adw::ActionRow::builder()
            .title(title)
            .subtitle(subtitle)
            .use_markup(false)
            .activatable(true)
            .build();
        if with_cover {
            let picture = gtk::Picture::builder()
                .width_request(ROW_COVER_W)
                .height_request(ROW_COVER_H)
                .can_shrink(true)
                .content_fit(gtk::ContentFit::Cover)
                .build();
            let placeholder = gtk::Image::from_icon_name("image-x-generic-symbolic");
            placeholder.set_pixel_size(24);
            placeholder.set_halign(gtk::Align::Center);
            placeholder.set_valign(gtk::Align::Center);
            let overlay = gtk::Overlay::new();
            overlay.set_size_request(ROW_COVER_W, ROW_COVER_H);
            // Sin límite, el `Picture` pide el ancho de la imagen (230 px) y la
            // fila se estira; el `Clamp` lo fija al ancho de `ROW_COVER_W`.
            let clamp = adw::Clamp::builder()
                .maximum_size(ROW_COVER_W)
                .tightening_threshold(ROW_COVER_W)
                .child(&picture)
                .build();
            overlay.set_child(Some(&clamp));
            overlay.add_overlay(&placeholder);
            row.add_prefix(&overlay);
            self.cover_widgets
                .borrow_mut()
                .push((picture, placeholder));
        }

        if self.kind == Kind::History {
            let delete = gtk::Button::builder()
                .icon_name("user-trash-symbolic")
                .valign(gtk::Align::Center)
                .tooltip_text("Quitar de continuar viendo")
                .css_classes(["flat", "circular"])
                .build();
            delete.update_property(&[gtk::accessible::Property::Label("Quitar de continuar viendo")]);
            let page = Rc::downgrade(self);
            let row_weak = row.downgrade();
            delete.connect_clicked(move |_| {
                if let (Some(page), Some(row)) = (page.upgrade(), row_weak.upgrade()) {
                    page.delete_entry(position, &row);
                }
            });
            row.add_suffix(&delete);
        }

        let icon = match self.kind {
            Kind::Episodes | Kind::Results | Kind::History => "media-playback-start-symbolic",
            _ => "go-next-symbolic",
        };
        row.add_suffix(&gtk::Image::from_icon_name(icon));
        row
    }

    /// Quita una entrada de «Continuar viendo» editando el historial de
    /// ani-cli-mx. La fila se oculta al instante y se puede deshacer.
    fn delete_entry(self: &Rc<Self>, position: usize, row: &adw::ActionRow) {
        let Some(entry) = self.rows.borrow().get(position).cloned() else { return };
        let Some(window) = self.window.upgrade() else { return };
        match history::remove(&history::history_path(), &entry.index, &entry.label) {
            Ok(Some(removed)) => {
                row.set_visible(false);
                let left = self.remaining.get().saturating_sub(1);
                self.remaining.set(left);
                if left == 0 {
                    self.stack.set_visible_child_name("empty");
                }
                let generation = self.cover_generation.get();
                let page = Rc::downgrade(self);
                let row = row.downgrade();
                let message = format!("«{}» quitado de continuar viendo", removed.title);
                window.toast_undo(&message, move || {
                    if history::restore(&history::history_path(), &removed).is_err() {
                        return;
                    }
                    let Some(page) = page.upgrade() else { return };
                    // Si el menú se reconstruyó mientras tanto, el historial ya
                    // está restaurado y se verá al volver a abrirlo.
                    if page.cover_generation.get() != generation {
                        return;
                    }
                    if let Some(row) = row.upgrade() {
                        row.set_visible(true);
                    }
                    page.remaining.set(page.remaining.get() + 1);
                    if page.stack.visible_child_name().as_deref() == Some("empty") {
                        page.stack.set_visible_child_name("list");
                    }
                });
            }
            Ok(None) => window.toast("No encontré esa entrada en el historial"),
            Err(e) => window.toast(&format!("No se pudo quitar: {e}")),
        }
    }

    fn load_covers(self: &Rc<Self>, titles: Vec<String>) {
        let generation = self.cover_generation.get();
        let (tx, rx) = async_channel::unbounded();
        let worker = std::thread::Builder::new()
            .name("hasu-covers".into())
            .spawn(move || {
                covers::resolve_covers(titles, |index, path| {
                    let _ = tx.send_blocking((index, path));
                });
            });
        if worker.is_err() {
            return;
        }

        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while let Ok((index, path)) = rx.recv().await {
                let Some(page) = weak.upgrade() else { break };
                if page.cover_generation.get() != generation {
                    break;
                }
                // Clone the GTK handles so the RefCell borrow ends before `page`
                // is dropped at the end of this loop iteration.
                let widgets = page
                    .cover_widgets
                    .borrow()
                    .get(index)
                    .map(|(picture, placeholder)| (picture.clone(), placeholder.clone()));
                if let Some((picture, placeholder)) = widgets {
                    if let Some(filename) = path.to_str() {
                        picture.set_filename(Some(filename));
                        placeholder.set_visible(false);
                    }
                }
            }
        });
    }

    fn activated(&self, index: i32) {
        let Some(menu) = self.menu.borrow().clone() else { return };
        let Some(row) = usize::try_from(index).ok().and_then(|i| self.rows.borrow().get(i).cloned()) else {
            return;
        };
        if self.kind == Kind::Player && row.label.trim().eq_ignore_ascii_case("Descargar episodio actual") {
            let missing_aria2 = backend::which("aria2c").is_none();
            let missing_ytdlp = backend::which("yt-dlp").is_none();
            if missing_aria2 || missing_ytdlp {
                if let Some(w) = self.window.upgrade() {
                    let mut missing = Vec::new();
                    if missing_aria2 {
                        missing.push("aria2");
                    }
                    if missing_ytdlp {
                        missing.push("yt-dlp");
                    }
                    w.toast(&format!(
                        "Para descargar episodios falta instalar: {}",
                        missing.join(" y ")
                    ));
                }
                return;
            }
        }
        self.set_loading(match self.kind {
            Kind::Episodes => "Preparando el episodio…",
            Kind::Results => "Cargando episodios…",
            _ => "Un momento…",
        });
        menu.answer(&row);
    }

    fn submit_prompt(&self) {
        let text = self.prompt_entry.text().trim().to_string();
        if text.is_empty() {
            if let Some(w) = self.window.upgrade() {
                w.toast("Escribe qué quieres buscar");
            }
            return;
        }
        let Some(menu) = self.menu.borrow().clone() else { return };
        self.set_loading("Buscando…");
        menu.answer_text(&text);
    }
}

// ---------------------------------------------------------------------------
// Ventana principal
// ---------------------------------------------------------------------------

struct Home {
    entry: gtk::SearchEntry,
    media_row: adw::ComboRow,
    source_row: adw::ComboRow,
    quality_row: adw::ComboRow,
    dub_row: adw::SwitchRow,
    cont_row: adw::SwitchRow,
    popular: PopularSection,
}

/// Sección «Animes populares» de la pantalla de inicio.
struct PopularSection {
    root: gtk::Box,
    /// Contenedor vertical con las filas de tarjetas (comparten el scroll horizontal).
    rows: gtk::Box,
    /// Texto de búsqueda de cada tarjeta, en el orden en que se muestran.
    queries: RefCell<Vec<String>>,
    covers: RefCell<Vec<(gtk::Picture, gtk::Image)>>,
}

#[derive(Default)]
struct State {
    session: Option<Session>,
    /// Identifica la sesión activa; los eventos de otras se ignoran (0 = ninguna).
    session_id: u64,
    pages: Vec<Rc<MenuPage>>,
    last_log: Vec<String>,
    /// ¿La sesión actual es de anime? Decide si se piden portadas.
    covers: bool,
    /// Sesiones ya detenidas que podrían seguir cerrándose; al salir de la
    /// aplicación se espera a que terminen de verdad.
    stopping: Vec<Session>,
}

pub struct MainWindow {
    win: adw::ApplicationWindow,
    cli: Option<String>,
    nav: adw::NavigationView,
    toasts: adw::ToastOverlay,
    home: Home,
    state: RefCell<State>,
    next_id: Cell<u64>,
    /// Último aviso con «Deshacer»: el overlay encola los avisos, así que se
    /// descarta el anterior para que el botón visible siempre sea el del último.
    undo_toast: RefCell<Option<adw::Toast>>,
}

impl MainWindow {
    pub fn new(app: &adw::Application) -> Rc<MainWindow> {
        register_resources();
        let win = adw::ApplicationWindow::builder()
            .application(app)
            .title(APP_NAME)
            .default_width(520)
            .default_height(720)
            .build();
        let cli = backend::find_cli();
        let settings = Settings::load(&settings::config_path());

        let this = Rc::new_cyclic(|weak: &Weak<MainWindow>| {
            let (home, home_page) = build_home(weak, cli.is_some(), &settings);
            let nav = adw::NavigationView::new();
            nav.add(&home_page);
            let toasts = adw::ToastOverlay::new();
            toasts.set_child(Some(&nav));
            win.set_content(Some(&toasts));
            MainWindow {
                win: win.clone(),
                cli: cli.clone(),
                nav,
                toasts,
                home,
                state: RefCell::new(State::default()),
                next_id: Cell::new(0),
                undo_toast: RefCell::new(None),
            }
        });

        {
            let weak = Rc::downgrade(&this);
            this.nav.connect_popped(move |_, page| {
                if let Some(w) = weak.upgrade() {
                    w.on_popped(page);
                }
            });
        }
        this.sync_options();
        this.autosave_settings();
        if this.cli.is_some() {
            this.load_popular();
        }
        this
    }

    /// Guarda los ajustes en cuanto cambian (antes solo se guardaban al buscar).
    fn autosave_settings(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let save = Rc::new(move || {
            if let Some(w) = weak.upgrade() {
                w.save_settings();
            }
        });
        for row in [&self.home.media_row, &self.home.source_row, &self.home.quality_row] {
            let save = Rc::clone(&save);
            row.connect_selected_notify(move |_| save());
        }
        for row in [&self.home.dub_row, &self.home.cont_row] {
            let save = Rc::clone(&save);
            row.connect_active_notify(move |_| save());
        }
    }

    fn save_settings(&self) {
        self.current_settings().save(&settings::config_path());
    }

    pub fn present(&self) {
        self.win.present();
    }

    /// Aviso de texto plano: los mensajes de error pueden traer `&` o `<`
    /// (URLs, etc.) y como markup saldrían vacíos.
    fn toast(&self, msg: &str) {
        let toast = adw::Toast::builder().title(msg).use_markup(false).build();
        self.toasts.add_toast(toast);
    }

    /// Aviso con botón «Deshacer». El título nunca se interpreta como markup
    /// porque contiene nombres de anime (`&`, `<`…).
    fn toast_undo(&self, msg: &str, on_undo: impl Fn() + 'static) {
        let toast = adw::Toast::builder()
            .title(msg)
            .use_markup(false)
            .button_label("Deshacer")
            .timeout(6)
            .build();
        toast.connect_button_clicked(move |_| on_undo());
        if let Some(previous) = self.undo_toast.replace(Some(toast.clone())) {
            previous.dismiss();
        }
        self.toasts.add_toast(toast);
    }

    // -- animes populares ---------------------------------------------------
    /// Pide la lista en un hilo de fondo; la interfaz solo recibe eventos.
    fn load_popular(self: &Rc<Self>) {
        let (tx, rx) = async_channel::unbounded();
        let worker = std::thread::Builder::new()
            .name("hasu-popular".into())
            .spawn(move || {
                popular::load(|event| {
                    let _ = tx.send_blocking(event);
                });
            });
        if worker.is_err() {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while let Ok(event) = rx.recv().await {
                let Some(this) = weak.upgrade() else { break };
                match event {
                    popular::Event::List(items) => this.fill_popular(&items),
                    popular::Event::Cover(index, path) => this.set_popular_cover(index, &path),
                }
            }
        });
    }

    fn fill_popular(self: &Rc<Self>, items: &[popular::Item]) {
        let section = &self.home.popular;
        while let Some(child) = section.rows.first_child() {
            section.rows.remove(&child);
        }
        let mut queries = Vec::with_capacity(items.len());
        let mut covers = Vec::with_capacity(items.len());
        // Dos filas: la primera mitad de la lista arriba y el resto abajo.
        let per_row = items.len().div_ceil(POPULAR_ROWS).max(1);
        for chunk in items.chunks(per_row) {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
            for item in chunk {
                let (card, picture, placeholder) = popular_card(&item.title);
                let button = gtk::Button::builder()
                    .child(&card)
                    .css_classes(["flat"])
                    .tooltip_text(item.title.as_str())
                    .build();
                let weak = Rc::downgrade(self);
                let index = queries.len();
                button.connect_clicked(move |_| {
                    if let Some(w) = weak.upgrade() {
                        w.on_popular(index);
                    }
                });
                row.append(&button);
                queries.push(item.query.clone());
                covers.push((picture, placeholder));
            }
            section.rows.append(&row);
        }
        section.root.set_visible(!items.is_empty());
        section.queries.replace(queries);
        section.covers.replace(covers);
    }

    fn set_popular_cover(&self, index: usize, path: &std::path::Path) {
        let widgets = self
            .home
            .popular
            .covers
            .borrow()
            .get(index)
            .map(|(picture, placeholder)| (picture.clone(), placeholder.clone()));
        if let (Some((picture, placeholder)), Some(filename)) = (widgets, path.to_str()) {
            picture.set_filename(Some(filename));
            placeholder.set_visible(false);
        }
    }

    /// Tocar una portada busca ese anime (siempre como «Anime»).
    fn on_popular(self: &Rc<Self>, index: usize) {
        let Some(query) = self.home.popular.queries.borrow().get(index).cloned() else { return };
        // Busca siempre como anime sin tocar el selector ni los ajustes guardados.
        self.search(&query, true);
    }

    fn sync_options(&self) {
        let media = MEDIA[self.home.media_row.selected() as usize % MEDIA.len()].1;
        self.home.source_row.set_sensitive(media == "anime");
        self.home.cont_row.set_sensitive(media != "movie");
    }

    // -- acciones ----------------------------------------------------------
    fn current_settings(&self) -> Settings {
        Settings {
            media: self.home.media_row.selected(),
            source: self.home.source_row.selected(),
            quality: self.home.quality_row.selected(),
            dub: self.home.dub_row.is_active(),
            continuous: self.home.cont_row.is_active(),
        }
    }

    /// Argumentos comunes. `--type` y `--source` solo aplican a la búsqueda:
    /// el historial no los usa y chocarían con las reglas del script.
    fn common_args(&self, searching: bool, force_anime: bool) -> Vec<String> {
        let s = self.current_settings();
        let media = if force_anime { "anime" } else { MEDIA[s.media as usize % MEDIA.len()].1 };
        let mut args: Vec<String> = Vec::new();
        if searching {
            args.extend(["--type".into(), media.into()]);
            if let (Some(src), "anime") = (SOURCES[s.source as usize % SOURCES.len()].1, media) {
                args.extend(["--source".into(), src.into()]);
            }
        }
        if let Some(q) = QUALITY[s.quality as usize % QUALITY.len()].1 {
            args.extend(["-q".into(), q.into()]);
        }
        if s.dub {
            args.push("--dub".into());
        }
        if s.continuous && media != "movie" {
            args.push("--continuous".into());
        }
        args
    }

    fn on_search(self: &Rc<Self>) {
        let text = self.home.entry.text().trim().to_string();
        if text.is_empty() {
            self.toast("Escribe qué quieres buscar");
            return;
        }
        self.search(&text, false);
    }

    /// Lanza una búsqueda. `force_anime` la hace como anime sin importar el
    /// tipo elegido en el inicio (lo usan los populares).
    fn search(self: &Rc<Self>, text: &str, force_anime: bool) {
        let mut args = self.common_args(true, force_anime);
        args.extend(
            text.split_whitespace()
                .map(|w| w.trim_start_matches('-'))
                .filter(|w| !w.is_empty())
                .map(String::from),
        );
        let covers = force_anime || self.home.media_row.selected() == 0;
        self.start_session(args, Kind::Results, covers);
    }

    fn on_history(self: &Rc<Self>) {
        let mut args = vec!["-c".to_string()];
        args.extend(self.common_args(false, false));
        self.start_session(args, Kind::History, true);
    }

    // -- sesión ------------------------------------------------------------
    fn start_session(self: &Rc<Self>, args: Vec<String>, first_kind: Kind, covers: bool) {
        let Some(cli) = self.cli.clone() else { return };
        self.cancel_session();
        self.state.borrow_mut().covers = covers;
        self.push(MenuPage::new(Rc::downgrade(self), first_kind, covers));

        let (tx, rx) = async_channel::unbounded();
        let started = backend::find_dmenu_exe().and_then(|exe| Session::start(&cli, &args, &exe, tx));
        match started {
            Ok(session) => {
                let id = self.next_id.get() + 1;
                self.next_id.set(id);
                {
                    let mut st = self.state.borrow_mut();
                    st.session = Some(session);
                    st.session_id = id;
                }
                let weak = Rc::downgrade(self);
                glib::spawn_future_local(async move {
                    while let Ok(ev) = rx.recv().await {
                        let Some(this) = weak.upgrade() else { break };
                        if this.state.borrow().session_id != id {
                            break; // sesión reemplazada o cancelada
                        }
                        match ev {
                            Event::Menu(m) => this.on_menu(m),
                            Event::Status(t) => this.on_status(&t),
                            Event::Exit { code, tail } => {
                                this.on_exit(code, &tail);
                                break;
                            }
                        }
                    }
                });
            }
            Err(e) => {
                self.state.borrow_mut().pages.clear();
                self.nav.pop_to_tag("home");
                self.toast(&format!("No se pudo iniciar ani-cli-mx: {e}"));
            }
        }
    }

    /// Termina la sesión actual (si la hay) y vuelve al inicio.
    pub fn cancel_session(&self) {
        let (session, had_pages) = {
            let mut st = self.state.borrow_mut();
            st.session_id = 0;
            let session = st.session.take();
            if let Some(s) = &session {
                st.last_log = s.log();
            }
            let had_pages = !st.pages.is_empty();
            st.pages.clear();
            (session, had_pages)
        };
        if let Some(s) = session {
            self.retire(s);
        }
        if had_pages {
            self.nav.pop_to_tag("home");
        }
    }

    /// Detiene una sesión sin bloquear y la recuerda hasta que termine, para
    /// poder esperarla si la aplicación se cierra justo después.
    fn retire(&self, session: Session) {
        session.stop();
        let mut st = self.state.borrow_mut();
        st.stopping.retain(|s| !s.has_exited());
        st.stopping.push(session);
    }

    /// Cierre de la aplicación: termina ani-cli-mx (y con él el reproductor) y
    /// espera a que lo haga, forzándolo si ignora la señal.
    pub fn shutdown(&self) {
        let (session, stopping) = {
            let mut st = self.state.borrow_mut();
            st.session_id = 0;
            st.pages.clear();
            (st.session.take(), std::mem::take(&mut st.stopping))
        };
        let grace = Duration::from_secs(5);
        if let Some(s) = session {
            s.stop_and_wait(grace);
        }
        for s in stopping {
            s.stop_and_wait(grace);
        }
    }

    fn push(&self, page: Rc<MenuPage>) {
        self.state.borrow_mut().pages.push(Rc::clone(&page));
        self.nav.push(&page.page);
    }

    fn on_status(&self, text: &str) {
        let page = self.state.borrow().pages.last().cloned();
        if let Some(p) = page {
            p.update_status(text);
        }
    }

    fn on_menu(self: &Rc<Self>, menu: Menu) {
        let kind = menu.kind();
        // ¿Ya hay una pantalla de este tipo? Entonces se vuelve a ella.
        let (existing, trimmed) = {
            let mut st = self.state.borrow_mut();
            match st.pages.iter().rposition(|p| p.kind == kind) {
                Some(idx) => {
                    let page = Rc::clone(&st.pages[idx]);
                    let trimmed = idx + 1 < st.pages.len();
                    // se recortan antes de hacer pop para ignorar sus señales
                    st.pages.truncate(idx + 1);
                    (Some(page), trimmed)
                }
                None => (None, false),
            }
        };
        let page = match existing {
            Some(p) => {
                if trimmed {
                    self.nav.pop_to_page(&p.page);
                }
                p
            }
            None => {
                let show_covers = kind == Kind::History
                    || (kind == Kind::Results && self.state.borrow().covers);
                let p = MenuPage::new(Rc::downgrade(self), kind, show_covers);
                self.push(Rc::clone(&p));
                p
            }
        };
        page.set_menu(menu);
    }

    fn on_exit(&self, code: i32, tail: &[String]) {
        let had_pages = {
            let mut st = self.state.borrow_mut();
            st.session_id = 0;
            if let Some(s) = st.session.take() {
                st.last_log = s.log();
            }
            let had = !st.pages.is_empty();
            st.pages.clear();
            had
        };
        self.nav.pop_to_tag("home");
        if (code != 0 && code != 130) || (had_pages && !tail.is_empty() && code != 0) {
            let msg = tail
                .last()
                .cloned()
                .unwrap_or_else(|| format!("ani-cli-mx terminó con código {code}"));
            self.toast(&msg.chars().take(160).collect::<String>());
        }
    }

    fn on_popped(&self, page: &adw::NavigationPage) {
        let (idx, removed, session) = {
            let mut st = self.state.borrow_mut();
            let Some(idx) = st.pages.iter().position(|p| &p.page == page) else {
                return; // lo quitamos nosotros
            };
            let removed: Vec<Rc<MenuPage>> = st.pages.drain(idx..).collect();
            let session = if idx == 0 {
                st.session_id = 0;
                st.session.take()
            } else {
                None
            };
            (idx, removed, session)
        };
        if idx == 0 {
            // salió de la primera pantalla: se termina la sesión
            if let Some(s) = session {
                self.retire(s);
            }
            return;
        }
        let menu = removed[0].menu.borrow().clone();
        if let Some(m) = menu.filter(|m| !m.answered()) {
            // «atrás» = Esc en dmenu; ani-cli-mx vuelve al menú anterior
            m.cancel();
            let prev = self.state.borrow().pages.last().cloned();
            if let Some(p) = prev {
                p.set_loading("Volviendo…");
            }
        }
    }

    // -- diálogos ----------------------------------------------------------
    pub fn show_log(&self) {
        let win = adw::Window::builder()
            .transient_for(&self.win)
            .modal(true)
            .default_width(640)
            .default_height(420)
            .title("Registro")
            .build();
        let tv = gtk::TextView::builder()
            .editable(false)
            .monospace(true)
            .wrap_mode(gtk::WrapMode::WordChar)
            .left_margin(12)
            .right_margin(12)
            .top_margin(12)
            .bottom_margin(12)
            .build();
        let log = {
            let st = self.state.borrow();
            match &st.session {
                Some(s) => s.log(),
                None => st.last_log.clone(),
            }
        };
        let text = if log.is_empty() {
            "Sin mensajes todavía.".to_string()
        } else {
            log.join("\n")
        };
        tv.buffer().set_text(&text);
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&adw::HeaderBar::new());
        toolbar.set_content(Some(&gtk::ScrolledWindow::builder().child(&tv).build()));
        win.set_content(Some(&toolbar));
        // Escape cierra el registro (una `adw::Window` no lo hace por sí sola).
        let shortcuts = gtk::ShortcutController::new();
        shortcuts.add_shortcut(gtk::Shortcut::new(
            gtk::ShortcutTrigger::parse_string("Escape"),
            Some(gtk::CallbackAction::new(|widget, _| {
                if let Some(window) = widget.downcast_ref::<gtk::Window>() {
                    window.close();
                }
                glib::Propagation::Stop
            })),
        ));
        win.add_controller(shortcuts);
        win.present();
    }

    /// Abre la página del proyecto en el navegador (por el portal si hay sandbox).
    pub fn open_project(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        gtk::UriLauncher::new(PROJECT_URL).launch(Some(&self.win), gio::Cancellable::NONE, move |res| {
            if let (Err(e), Some(w)) = (res, weak.upgrade()) {
                w.toast(&format!("No se pudo abrir el navegador: {e}"));
            }
        });
    }

    pub fn show_about(&self) {
        let issues = format!("{PROJECT_URL}/issues");
        let about = adw::AboutDialog::builder()
            .application_name(APP_NAME)
            .application_icon(APP_ID)
            .version(VERSION)
            .developer_name("Gustavo Gilabert")
            .developers(["Gustavo Gilabert https://github.com/Gustavomagno18"])
            .copyright("© 2026 Gustavo Gilabert")
            .license_type(gtk::License::Gpl30)
            .comments(
                "Interfaz gráfica para ani-cli-mx hecha con GTK4 y libadwaita: busca anime, \
                 películas, series y doramas, elige el episodio y lo reproduce con mpv. \
                 Hasu no incluye ni aloja contenido.",
            )
            .website(PROJECT_URL)
            .issue_url(issues.as_str())
            .release_notes_version(VERSION)
            .release_notes(
                "<p>Novedades:</p><ul>\
                 <li>Mejoras en el código</li>\
                 <li>Ahora la opción de buscar otro contenido en un capitulo funciona correctamente con un menú para cada opción</li>\
                 <li>Busqueda de Hunter x Hunter (2011) corregida</li>\
                 <li>Descargas de capítulos más rápida disponible en más opciones de contenido</li></ul>",
            )
            .debug_info(self.debug_info())
            .debug_info_filename("hasu-informacion.txt")
            .build();
        about.add_link("ani-cli-mx, el motor que usa Hasu", ANI_CLI_MX_URL);
        about.add_acknowledgement_section(
            Some("Proyectos y servicios que Hasu usa"),
            &[
                "ani-cli-mx https://github.com/Gildedboy/ani-cli-mx",
                "mpv https://mpv.io",
                "AniList (populares y portadas) https://anilist.co",
                "Jikan / MyAnimeList (portadas de respaldo) https://jikan.moe",
                "Octicons (icono de GitHub) https://primer.style/octicons",
            ],
        );
        about.present(Some(&self.win));
    }

    /// Texto de diagnóstico para la pestaña «Solución de problemas» del diálogo
    /// (con botón de copiar/guardar): útil al reportar un error.
    fn debug_info(&self) -> String {
        let tool = |name: &str| {
            backend::which(name)
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "no encontrado".to_string())
        };
        let history_file = history::history_path();
        let entries = history::entries(&history_file).len();
        let (images, bytes) = covers::cache_usage();
        let session = std::env::var("XDG_SESSION_TYPE")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if std::env::var_os("WAYLAND_DISPLAY").is_some() { "wayland" } else { "desconocida" }.into()
            });
        let package = if std::env::var_os("FLATPAK_ID").is_some() { "Flatpak" } else { "nativo" };
        format!(
            "Hasu {VERSION} ({package})\n\
             GTK {}.{}.{} · libadwaita {}.{}.{}\n\
             Sesión gráfica: {session}\n\
             \n\
             ani-cli-mx: {}\n\
             mpv: {}\n\
             curl: {}\n\
             yt-dlp: {}\n\
             \n\
             Historial: {} ({} {})\n\
             Ajustes: {}\n\
             Caché de portadas: {} ({images} {}, {:.1} MB)\n",
            gtk::major_version(),
            gtk::minor_version(),
            gtk::micro_version(),
            adw::major_version(),
            adw::minor_version(),
            adw::micro_version(),
            self.cli.clone().unwrap_or_else(|| "no encontrado".to_string()),
            tool("mpv"),
            tool("curl"),
            tool("yt-dlp"),
            history_file.display(),
            entries,
            if entries == 1 { "entrada" } else { "entradas" },
            settings::config_path().display(),
            covers::cache_dir().display(),
            if images == 1 { "imagen" } else { "imágenes" },
            bytes as f64 / 1_048_576.0,
        )
    }
}

// ---------------------------------------------------------------------------
// Pantalla de inicio
// ---------------------------------------------------------------------------

fn build_home(window: &Weak<MainWindow>, has_cli: bool, settings: &Settings) -> (Home, adw::NavigationPage) {
    let toolbar = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    // `pack_end` apila de derecha a izquierda: se ve consola · GitHub · información.
    header.pack_end(&header_button("help-about-symbolic", "Información y acerca de Hasu", "app.about"));
    header.pack_end(&header_button("github-symbolic", "Página del proyecto en GitHub", "app.github"));
    header.pack_end(&header_button("utilities-terminal-symbolic", "Registro de ani-cli-mx", "app.log"));
    toolbar.add_top_bar(&header);

    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(18)
        .margin_top(12)
        .margin_bottom(24)
        .build();
    content.append(
        &gtk::Label::builder()
            .label("¿Qué quieres ver hoy?")
            .css_classes(["title-1"])
            .margin_top(12)
            .build(),
    );

    let entry = gtk::SearchEntry::builder()
        .placeholder_text("Busca un anime, película, serie o dorama")
        .build();
    {
        let w = window.clone();
        entry.connect_activate(move |_| {
            if let Some(w) = w.upgrade() {
                w.on_search();
            }
        });
    }
    content.append(&entry);

    let group = adw::PreferencesGroup::new();
    let media_row = adw::ComboRow::builder()
        .title("Tipo de contenido")
        .model(&string_list(&MEDIA))
        .build();
    let source_row = adw::ComboRow::builder()
        .title("Fuente de anime")
        .subtitle("Solo aplica a anime")
        .model(&string_list(&SOURCES))
        .build();
    let quality_row = adw::ComboRow::builder()
        .title("Calidad")
        .model(&string_list(&QUALITY))
        .build();
    let dub_row = adw::SwitchRow::builder()
        .title("Doblaje")
        .subtitle("Pide la versión doblada si existe")
        .build();
    let cont_row = adw::SwitchRow::builder()
        .title("Modo continuo")
        .subtitle("Pasa al siguiente episodio en la misma ventana de mpv")
        .build();
    for r in [
        media_row.upcast_ref::<gtk::Widget>(),
        source_row.upcast_ref(),
        quality_row.upcast_ref(),
        dub_row.upcast_ref(),
        cont_row.upcast_ref(),
    ] {
        group.add(r);
    }
    // valores guardados (se ignoran índices fuera de rango)
    let clamp_idx = |v: u32, len: usize| if (v as usize) < len { v } else { 0 };
    media_row.set_selected(clamp_idx(settings.media, MEDIA.len()));
    source_row.set_selected(clamp_idx(settings.source, SOURCES.len()));
    quality_row.set_selected(clamp_idx(settings.quality, QUALITY.len()));
    dub_row.set_active(settings.dub);
    cont_row.set_active(settings.continuous);
    {
        let w = window.clone();
        media_row.connect_selected_notify(move |_| {
            if let Some(w) = w.upgrade() {
                w.sync_options();
            }
        });
    }
    content.append(&group);

    let buttons = gtk::Box::builder().spacing(12).halign(gtk::Align::Center).build();
    let search_btn = gtk::Button::builder()
        .label("Buscar")
        .css_classes(["suggested-action", "pill"])
        .build();
    {
        let w = window.clone();
        search_btn.connect_clicked(move |_| {
            if let Some(w) = w.upgrade() {
                w.on_search();
            }
        });
    }
    let hist_btn = gtk::Button::builder()
        .label("Continuar viendo")
        .css_classes(["pill"])
        .build();
    {
        let w = window.clone();
        hist_btn.connect_clicked(move |_| {
            if let Some(w) = w.upgrade() {
                w.on_history();
            }
        });
    }
    buttons.append(&search_btn);
    buttons.append(&hist_btn);
    content.append(&buttons);

    let popular = build_popular();

    if has_cli {
        let clamp = adw::Clamp::builder()
            .maximum_size(560)
            .margin_start(PAGE_MARGIN)
            .margin_end(PAGE_MARGIN)
            .child(&content)
            .build();
        // El menú queda centrado y angosto; los populares van fuera del
        // `Clamp` para ocupar todo el ancho de la ventana.
        let page_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .build();
        page_box.append(&clamp);
        page_box.append(&popular.root);
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&page_box)
            .build();
        toolbar.set_content(Some(&scroller));
    } else {
        let status = adw::StatusPage::builder()
            .icon_name("dialog-warning-symbolic")
            .title("No encuentro ani-cli-mx")
            .description("Instálalo y vuelve a abrir Hasu.\n\nArch: yay -S ani-cli-mx o paru -S ani-cli-mx")
            .build();
        toolbar.set_content(Some(&status));
    }

    let page = adw::NavigationPage::builder()
        .title(APP_NAME)
        .tag("home")
        .child(&toolbar)
        .build();
    (Home { entry, media_row, source_row, quality_row, dub_row, cont_row, popular }, page)
}

// ---------------------------------------------------------------------------
// Animes populares
// ---------------------------------------------------------------------------

/// Margen lateral de la página de inicio.
const PAGE_MARGIN: i32 = 18;
/// Filas de tarjetas en la sección de populares.
const POPULAR_ROWS: usize = 2;
const CARD_W: i32 = 150;
const CARD_H: i32 = 214;
/// Portada de las filas de Resultados / Continuar viendo.
const ROW_COVER_W: i32 = 90;
const ROW_COVER_H: i32 = 128;

/// Sección vacía y oculta: aparece sola cuando llega la lista.
/// Las tarjetas van en dos filas con un scroll lateral compartido.
fn build_popular() -> PopularSection {
    let root = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .margin_bottom(24)
        .visible(false)
        .build();
    root.append(
        &gtk::Label::builder()
            .label("Animes populares")
            .xalign(0.0)
            .margin_start(PAGE_MARGIN)
            .css_classes(["title-4"])
            .build(),
    );
    // Los márgenes van dentro del scroll: la primera tarjeta queda alineada
    // con el resto del contenido y al desplazar las tarjetas llegan al borde.
    let rows = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .margin_start(PAGE_MARGIN - 4)
        .margin_end(PAGE_MARGIN)
        .margin_bottom(10) // espacio para la barra de scroll flotante
        .build();
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Automatic)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .child(&rows)
        .build();
    // La rueda vertical del ratón mueve el carrusel de lado. Al llegar a un
    // borde se deja pasar el evento para que la página siga desplazándose.
    let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    wheel.set_propagation_phase(gtk::PropagationPhase::Capture);
    let adjustment = scroller.hadjustment();
    wheel.connect_scroll(move |_, _dx, dy| {
        let max = (adjustment.upper() - adjustment.page_size()).max(adjustment.lower());
        let current = adjustment.value();
        let target = (current + dy * f64::from(CARD_W)).clamp(adjustment.lower(), max);
        if (target - current).abs() < f64::EPSILON {
            return glib::Propagation::Proceed;
        }
        adjustment.set_value(target);
        glib::Propagation::Stop
    });
    scroller.add_controller(wheel);
    root.append(&scroller);
    PopularSection {
        root,
        rows,
        queries: RefCell::new(Vec::new()),
        covers: RefCell::new(Vec::new()),
    }
}

/// Tarjeta con portada (marcador hasta que llegue la imagen) y título.
fn popular_card(title: &str) -> (adw::Clamp, gtk::Picture, gtk::Image) {
    let picture = gtk::Picture::builder()
        .width_request(CARD_W)
        .height_request(CARD_H)
        .can_shrink(true)
        .content_fit(gtk::ContentFit::Cover)
        .build();
    let placeholder = gtk::Image::from_icon_name("image-x-generic-symbolic");
    placeholder.set_pixel_size(24);
    placeholder.set_halign(gtk::Align::Center);
    placeholder.set_valign(gtk::Align::Center);
    let overlay = gtk::Overlay::builder()
        .halign(gtk::Align::Center)
        .overflow(gtk::Overflow::Hidden)
        .css_classes(["card"])
        .build();
    overlay.set_size_request(CARD_W, CARD_H);
    overlay.set_child(Some(&picture));
    overlay.add_overlay(&placeholder);

    let label = gtk::Label::builder()
        .label(title)
        .use_markup(false)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .lines(2)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .max_width_chars(8) // el ancho lo marca la portada, no el título
        .justify(gtk::Justification::Center)
        .css_classes(["caption"])
        .build();
    let card = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .halign(gtk::Align::Center)
        .tooltip_text(title)
        .build();
    card.append(&overlay);
    card.append(&label);
    // Un `Picture` pide como ancho natural el de la imagen (230 px) y una
    // etiqueta larga el de su texto: sin límite, la tarjeta se ensancha y caben
    // menos columnas. El `Clamp` fija el ancho natural al de la portada.
    let clamp = adw::Clamp::builder()
        .maximum_size(CARD_W)
        .tightening_threshold(CARD_W)
        .child(&card)
        .build();
    (clamp, picture, placeholder)
}

// ---------------------------------------------------------------------------
// Barra superior y recursos
// ---------------------------------------------------------------------------

/// Botón de icono para la barra superior que activa una acción de la aplicación.
fn header_button(icon: &str, tooltip: &str, action: &str) -> gtk::Button {
    let button = gtk::Button::builder()
        .icon_name(icon)
        .tooltip_text(tooltip)
        .action_name(action)
        .build();
    button.update_property(&[gtk::accessible::Property::Label(tooltip)]);
    button
}

/// Registra los recursos embebidos y los añade al tema de iconos, para poder
/// usar `github-symbolic` (Adwaita no trae el logotipo de GitHub).
fn register_resources() {
    match gio::Resource::from_data(&glib::Bytes::from_static(RESOURCES)) {
        Ok(resource) => gio::resources_register(&resource),
        Err(e) => eprintln!("Hasu: no se pudieron cargar los recursos: {e}"),
    }
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::IconTheme::for_display(&display).add_resource_path(RESOURCE_ICONS);
    }
}

//! The Appearance group of the Captions tab: the font, the opacity and the
//! tint of the captions, and the way back to the built-in look.
//!
//! Each control writes its key at once, with no confirmation. The slider
//! writes once it rests, not on every pixel of a drag. A store whose schema
//! predates the keys gets no group.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4 as gtk;
use gtk4::{gdk, glib, pango};
use libadwaita as adw;
use libadwaita::prelude::*;

use myna_platform::captions::Surface;
use myna_settings::captions_look::{
    DEFAULT_FONT, KEY_FADE, KEY_FONT, KEY_OPACITY, KEY_TINT, Rgb, SHELL_OPACITY, SHELL_TINT,
    WINDOW_OPACITY, WINDOW_TINT,
};
use myna_settings::captions_scrollback;

use crate::processing_ui::ProcessingUi;

/// How long the slider rests before its value is written.
const WRITE_AFTER: Duration = Duration::from_millis(250);

/// What the captions look like where nothing is stored, per surface: the
/// font, the opacity in percent and the tint.
fn built_in(surface: Surface) -> (&'static str, u8, Rgb) {
    match surface {
        Surface::Shell => (DEFAULT_FONT, SHELL_OPACITY, SHELL_TINT),
        Surface::Window => (DEFAULT_FONT, WINDOW_OPACITY, WINDOW_TINT),
    }
}

/// Whether the store's schema has all three keys.
pub(crate) fn available(settings: &gio::Settings) -> bool {
    settings.settings_schema().is_some_and(|schema| {
        [KEY_FONT, KEY_OPACITY, KEY_TINT]
            .iter()
            .all(|key| schema.has_key(key))
    })
}

struct Appearance {
    settings: gio::Settings,
    built_in: (&'static str, u8, Rgb),
    font: gtk::FontDialogButton,
    opacity: gtk::Scale,
    tint: gtk::ColorDialogButton,
    fade: Option<(adw::ActionRow, gtk::Switch)>,
    reset: gtk::Button,
    syncing: Cell<bool>,
    pending: RefCell<Option<glib::SourceId>>,
}

/// The group, or `None` where the store cannot hold the look.
#[expect(
    clippy::too_many_lines,
    reason = "pre-existing long function; tracked for burn-down in split-config-monoliths-and-tighten-layering"
)]
pub(crate) fn group(ui: &Rc<ProcessingUi>, surface: Surface) -> Option<adw::PreferencesGroup> {
    let settings = ui.settings.clone();
    if !available(&settings) {
        return None;
    }
    let gettext = gettextrs::gettext;
    let built_in = built_in(surface);
    let font = gtk::FontDialogButton::new(Some(
        gtk::FontDialog::builder()
            .title(gettext("Captions Font"))
            .modal(true)
            .build(),
    ));
    font.set_valign(gtk::Align::Center);
    shrink_labels(font.upcast_ref());
    let opacity = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 1.0);
    opacity.set_draw_value(true);
    opacity.set_value_pos(gtk::PositionType::Right);
    opacity.set_format_value_func(|_, value| format!("{value:.0}%"));
    opacity.set_hexpand(true);
    opacity.set_size_request(160, -1);
    opacity.add_css_class("captions-opacity");
    let tint = gtk::ColorDialogButton::new(Some(
        gtk::ColorDialog::builder()
            .title(gettext("Captions Tint"))
            .with_alpha(false)
            .modal(true)
            .build(),
    ));
    tint.set_valign(gtk::Align::Center);
    let fade = settings
        .settings_schema()
        .is_some_and(|schema| schema.has_key(KEY_FADE))
        .then(|| {
            let switch = gtk::Switch::builder().valign(gtk::Align::Center).build();
            switch.update_property(&[gtk::accessible::Property::Label(&gettext(
                "Fade When Paused",
            ))]);
            let row = adw::ActionRow::builder()
                .title(gettext("Fade When Paused"))
                .subtitle(gettext(
                    "The words fade a few seconds after the sound stops. Off, they stay until it plays again.",
                ))
                .title_lines(0)
                .subtitle_lines(0)
                .activatable_widget(&switch)
                .build();
            row.add_suffix(&switch);
            (row, switch)
        });
    let reset = gtk::Button::builder()
        .label(gettext("Reset"))
        .valign(gtk::Align::Center)
        .build();

    let appearance = Rc::new(Appearance {
        settings,
        built_in,
        font,
        opacity,
        tint,
        fade,
        reset,
        syncing: Cell::new(false),
        pending: RefCell::default(),
    });
    appearance.wire();
    appearance.refresh();

    let large = gtk::Settings::default()
        .is_some_and(|s| myna_control::graphs_view::large_text(s.gtk_xft_dpi()));
    let group = adw::PreferencesGroup::builder()
        .title(gettext("Appearance"))
        .description(gettext(
            "How the captions look. The words stay readable on any tint.",
        ))
        .build();
    let name = |widget: &gtk::Widget, label: &str| {
        widget.update_property(&[gtk::accessible::Property::Label(label)]);
    };
    name(appearance.font.upcast_ref(), &gettext("Font"));
    name(
        appearance.opacity.upcast_ref(),
        &gettext("Background Opacity"),
    );
    name(appearance.tint.upcast_ref(), &gettext("Background Tint"));
    for row in rows(&gettext("Font"), &appearance.font, large)
        .into_iter()
        .chain(rows(
            &gettext("Background Opacity"),
            &appearance.opacity,
            large,
        ))
        .chain(rows(&gettext("Background Tint"), &appearance.tint, large))
    {
        group.add(&row);
    }
    if let Some((row, _)) = &appearance.fade {
        group.add(row);
    }
    for row in scrollback(&appearance.settings, large) {
        group.add(&row);
    }
    let back = adw::ActionRow::builder()
        .title(gettext("Reset Appearance"))
        .subtitle(gettext("Back to the built-in look"))
        .build();
    back.add_suffix(&appearance.reset);
    back.set_activatable_widget(Some(&appearance.reset));
    group.add(&back);

    let id = appearance.settings.connect_changed(None, {
        let appearance = Rc::clone(&appearance);
        move |_, key| {
            if [KEY_FONT, KEY_OPACITY, KEY_TINT, KEY_FADE].contains(&key) {
                appearance.refresh();
            }
        }
    });
    let id = RefCell::new(Some(id));
    group.connect_destroy(move |_| {
        appearance.flush();
        if let Some(id) = id.take() {
            appearance.settings.disconnect(id);
        }
    });
    Some(group)
}

/// How far back the captions can be scrolled, where the store has the key.
fn scrollback(settings: &gio::Settings, large: bool) -> Vec<adw::ActionRow> {
    let gettext = gettextrs::gettext;
    if !settings
        .settings_schema()
        .is_some_and(|schema| schema.has_key(captions_scrollback::KEY))
    {
        return Vec::new();
    }
    let most = f64::from(u32::try_from(captions_scrollback::MOST).unwrap_or(u32::MAX));
    let spin = gtk::SpinButton::with_range(0.0, most, 10_000.0);
    spin.set_valign(gtk::Align::Center);
    let title = gettext("Scrollback");
    spin.update_property(&[gtk::accessible::Property::Label(&title)]);
    settings
        .bind(captions_scrollback::KEY, &spin, "value")
        .build();
    let rows = rows(&title, &spin, large);
    if let Some(row) = rows.first() {
        row.set_subtitle(&gettext(
            "How many characters of earlier captions you can scroll back to. 50000 is about an hour of speech.",
        ));
        row.set_subtitle_lines(0);
    }
    rows
}

/// A row with `control` beside its title, or under it when large text would
/// squeeze the title.
fn rows(title: &str, control: &impl IsA<gtk::Widget>, large: bool) -> Vec<adw::ActionRow> {
    let row = adw::ActionRow::builder()
        .title(title)
        .title_lines(0)
        .build();
    if !large {
        row.add_suffix(control);
        return vec![row];
    }
    control.set_hexpand(true);
    let below = adw::ActionRow::new();
    below.add_suffix(control);
    vec![row, below]
}

/// Let every label under `widget` end in an ellipsis, so a long font name
/// narrows the button instead of widening the window.
fn shrink_labels(widget: &gtk::Widget) {
    if let Some(label) = widget.downcast_ref::<gtk::Label>() {
        label.set_ellipsize(pango::EllipsizeMode::End);
    }
    let mut child = widget.first_child();
    while let Some(c) = child {
        shrink_labels(&c);
        child = c.next_sibling();
    }
}

impl Appearance {
    fn stored(&self, key: &str) -> Option<glib::Variant> {
        self.settings.user_value(key)
    }

    /// Show what is stored, or the built-in look. Showing writes nothing.
    fn refresh(&self) {
        self.syncing.set(true);
        let font = self
            .stored(KEY_FONT)
            .and_then(|v| v.str().map(str::to_owned))
            .filter(|f| !f.is_empty());
        self.font
            .set_font_desc(&pango::FontDescription::from_string(
                font.as_deref().unwrap_or(self.built_in.0),
            ));
        if self.pending.borrow().is_none() {
            let percent = self
                .stored(KEY_OPACITY)
                .and_then(|v| v.get::<i32>())
                .unwrap_or_else(|| i32::from(self.built_in.1));
            self.opacity.set_value(f64::from(percent));
        }
        let tint = self
            .stored(KEY_TINT)
            .and_then(|v| v.str().and_then(Rgb::parse))
            .unwrap_or(self.built_in.2);
        self.tint.set_rgba(&gdk::RGBA::new(
            f32::from(tint.0) / 255.0,
            f32::from(tint.1) / 255.0,
            f32::from(tint.2) / 255.0,
            1.0,
        ));
        if let Some((_, fade)) = &self.fade {
            fade.set_active(self.settings.boolean(KEY_FADE));
        }
        self.reset.set_sensitive(
            [KEY_FONT, KEY_OPACITY, KEY_TINT]
                .iter()
                .any(|key| self.stored(key).is_some()),
        );
        self.syncing.set(false);
    }

    /// Write the slider's value now, if it has not been yet.
    fn flush(&self) {
        let Some(id) = self.pending.take() else {
            return;
        };
        id.remove();
        #[expect(
            clippy::as_conversions,
            clippy::cast_possible_truncation,
            reason = "GTK opacity slider f64 rounded to GSettings i32 percent"
        )]
        let percent = self.opacity.value().round() as i32;
        if let Err(e) = self.settings.set_int(KEY_OPACITY, percent) {
            myna_core::info_log!("config", "cannot store the captions opacity: {e}");
        }
    }

    fn wire(self: &Rc<Self>) {
        self.font.connect_font_desc_notify({
            let this = Rc::downgrade(self);
            move |button| {
                let Some(this) = this.upgrade().filter(|t| !t.syncing.get()) else {
                    return;
                };
                if let Some(desc) = button.font_desc() {
                    if let Err(e) = this.settings.set_string(KEY_FONT, &desc.to_string()) {
                        myna_core::info_log!("config", "cannot store the captions font: {e}");
                    }
                }
            }
        });
        self.tint.connect_rgba_notify({
            let this = Rc::downgrade(self);
            move |button| {
                let Some(this) = this.upgrade().filter(|t| !t.syncing.get()) else {
                    return;
                };
                let c = button.rgba();
                let channel = |v: f32| {
                    #[expect(
                        clippy::as_conversions,
                        clippy::cast_possible_truncation,
                        clippy::cast_sign_loss,
                        reason = "GTK RGBA channel clamped to 0.0..=255.0 fits in u8"
                    )]
                    let byte = (v * 255.0).round().clamp(0.0, 255.0) as u8;
                    byte
                };
                let hex = Rgb(channel(c.red()), channel(c.green()), channel(c.blue())).hex();
                if let Err(e) = this.settings.set_string(KEY_TINT, &hex) {
                    myna_core::info_log!("config", "cannot store the captions tint: {e}");
                }
            }
        });
        self.opacity.connect_value_changed({
            let this = Rc::downgrade(self);
            move |_| {
                let Some(this) = this.upgrade().filter(|t| !t.syncing.get()) else {
                    return;
                };
                if let Some(id) = this.pending.take() {
                    id.remove();
                }
                let later = Rc::downgrade(&this);
                let id = glib::timeout_add_local_once(WRITE_AFTER, move || {
                    if let Some(this) = later.upgrade() {
                        this.pending.take();
                        #[expect(
                            clippy::as_conversions,
                            clippy::cast_possible_truncation,
                            reason = "GTK opacity slider f64 rounded to GSettings i32 percent"
                        )]
                        let percent = this.opacity.value().round() as i32;
                        if let Err(e) = this.settings.set_int(KEY_OPACITY, percent) {
                            myna_core::info_log!(
                                "config",
                                "cannot store the captions opacity: {e}"
                            );
                        }
                    }
                });
                this.pending.replace(Some(id));
            }
        });
        if let Some((_, fade)) = &self.fade {
            fade.connect_active_notify({
                let this = Rc::downgrade(self);
                move |switch| {
                    let Some(this) = this.upgrade().filter(|t| !t.syncing.get()) else {
                        return;
                    };
                    if let Err(e) = this.settings.set_boolean(KEY_FADE, switch.is_active()) {
                        myna_core::info_log!("config", "cannot store the captions fade: {e}");
                    }
                }
            });
        }
        self.reset.connect_clicked({
            let this = Rc::downgrade(self);
            move |_| {
                let Some(this) = this.upgrade() else { return };
                if let Some(id) = this.pending.take() {
                    id.remove();
                }
                for key in [KEY_FONT, KEY_OPACITY, KEY_TINT] {
                    this.settings.reset(key);
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::processing_ui::tests::{all, store};
    use myna_graphs::graphs::Graphs;

    fn settings() -> gio::Settings {
        store(&Graphs::shipped())
    }

    fn controls(
        group: &adw::PreferencesGroup,
    ) -> (
        gtk::FontDialogButton,
        gtk::Scale,
        gtk::ColorDialogButton,
        gtk::Button,
    ) {
        let mut widgets = Vec::new();
        all(group.upcast_ref(), &mut widgets);
        let find = |what: &str| -> gtk::Widget {
            widgets
                .iter()
                .find(|w| w.type_().name() == what)
                .unwrap_or_else(|| panic!("a {what}"))
                .clone()
        };
        let reset = widgets
            .iter()
            .filter_map(|w| w.clone().downcast::<gtk::Button>().ok())
            .find(|b| b.label().as_deref() == Some("Reset"))
            .expect("a Reset button");
        (
            find("GtkFontDialogButton").downcast().unwrap(),
            find("GtkScale").downcast().unwrap(),
            find("GtkColorDialogButton").downcast().unwrap(),
            reset,
        )
    }

    fn built(surface: Surface) -> (Rc<ProcessingUi>, adw::PreferencesGroup) {
        let (ui, _page) = crate::processing_ui::tests::installed(&Graphs::shipped());
        let group = group(&ui, surface).expect("the group");
        (ui, group)
    }

    #[test]
    fn the_group_fits_a_narrow_window_at_large_text_whatever_the_font() {
        crate::ui::on_gtk_thread(|| {
            let gtk_settings = gtk::Settings::default().unwrap();
            let dpi = gtk_settings.gtk_xft_dpi();
            gtk_settings.set_gtk_xft_dpi(192 * 1024);
            let (ui, group) = built(Surface::Shell);
            ui.settings
                .set_string(
                    KEY_FONT,
                    "Ubuntu Sans Medium Condensed Extra Bold Italic 26",
                )
                .unwrap();
            let min = group.measure(gtk::Orientation::Horizontal, -1).0;
            gtk_settings.set_gtk_xft_dpi(dpi);
            assert!(min <= 360 - 24, "the group needs {min} px");
            let (font, ..) = controls(&group);
            let mut inside = Vec::new();
            all(font.upcast_ref(), &mut inside);
            let names: Vec<_> = inside
                .iter()
                .filter_map(|w| w.downcast_ref::<gtk::Label>())
                .collect();
            assert_ne!(names, <[&gtk4::Label; 0]>::default());
            for label in names {
                assert_ne!(
                    label.ellipsize(),
                    pango::EllipsizeMode::None,
                    "{:?} cannot shrink",
                    label.label()
                );
            }
        });
    }

    /// Under Settings' window, whose sweep lets a button's words wrap.
    #[test]
    fn the_font_is_named_on_one_line_where_the_row_has_room() {
        use crate::processing_ui::tests::{save_shot, settle_layout, shots_dir};
        crate::ui::on_gtk_thread(|| {
            crate::ui::register_resources();
            let (ui, group) = built(Surface::Shell);
            // Installed wherever the suite runs, and as long as Ubuntu's.
            let family = group
                .pango_context()
                .list_families()
                .into_iter()
                .find(|family| family.name().contains(' ') && family.name().len() > 8)
                .expect("a font named in two words")
                .name();
            let font = format!("{family} Bold Italic 26");
            ui.settings.set_string(KEY_FONT, &font).unwrap();
            let page = adw::PreferencesPage::new();
            page.add(&group);
            let window = gtk::Window::builder()
                .default_width(800)
                .default_height(560)
                .child(&page)
                .build();
            crate::ui::narrow::install(&window);
            crate::app::install_appearance_policy(window.upcast_ref());
            window.present();
            settle_layout(&window);
            let (font, opacity, ..) = controls(&group);
            let mut inside = Vec::new();
            all(font.upcast_ref(), &mut inside);
            let named: Vec<_> = inside
                .iter()
                .filter_map(|w| w.downcast_ref::<gtk::Label>())
                .collect();
            assert!(named.iter().any(|l| l.label().contains(family.as_str())));
            for label in named {
                assert_eq!(label.layout().line_count(), 1, "{:?}", label.label());
            }
            let number = opacity.first_child().expect("the number");
            let (number, bar) = [number, opacity.last_child().expect("the bar")]
                .map(|w| w.compute_bounds(&opacity).expect("laid out"))
                .into();
            let gap = number.x() - (bar.x() + bar.width());
            assert!(gap >= 20.0, "{gap} px between the slider and its number");
            if let Some(dir) = shots_dir() {
                save_shot(&window, &dir.join("captions-appearance-800.png"));
            }
            window.destroy();
        });
    }

    fn stored(settings: &gio::Settings, key: &str) -> bool {
        settings.user_value(key).is_some()
    }

    /// Run the main loop until `done`, at most a few seconds.
    fn spin_until(done: impl Fn() -> bool) {
        let context = glib::MainContext::default();
        let end = std::time::Instant::now() + Duration::from_secs(3);
        while !done() && std::time::Instant::now() < end {
            context.iteration(false);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn nothing_is_stored_until_a_control_is_used_and_the_controls_show_the_built_in_look() {
        crate::ui::on_gtk_thread(|| {
            let (ui, group) = built(Surface::Shell);
            let (font, opacity, tint, reset) = controls(&group);
            for key in [KEY_FONT, KEY_OPACITY, KEY_TINT] {
                assert!(!stored(&ui.settings, key), "{key}");
            }
            assert_eq!(font.font_desc().unwrap().to_string(), DEFAULT_FONT);
            assert_eq!(opacity.value(), 100.0);
            assert_eq!(tint.rgba().to_str(), "rgb(47,47,47)");
            assert!(!reset.is_sensitive());

            let (_ui, window) = built(Surface::Window);
            let (_, opacity, tint, _) = controls(&window);
            assert_eq!(opacity.value(), 55.0);
            assert_eq!(tint.rgba().to_str(), "rgb(0,0,0)");
        });
    }

    #[test]
    fn choosing_a_font_or_a_tint_is_stored_at_once() {
        crate::ui::on_gtk_thread(|| {
            let (ui, group) = built(Surface::Shell);
            let (font, _, tint, reset) = controls(&group);
            font.set_font_desc(&pango::FontDescription::from_string("Serif Italic 30"));
            assert_eq!(ui.settings.string(KEY_FONT), "Serif Italic 30");
            tint.set_rgba(&gdk::RGBA::new(1.0, 243.0 / 255.0, 176.0 / 255.0, 1.0));
            assert_eq!(ui.settings.string(KEY_TINT), "#fff3b0");
            assert!(reset.is_sensitive());
        });
    }

    #[test]
    fn the_fade_switch_is_on_by_default_and_writes_its_own_key() {
        crate::ui::on_gtk_thread(|| {
            let (ui, group) = built(Surface::Shell);
            let mut widgets = Vec::new();
            all(group.upcast_ref(), &mut widgets);
            let row = widgets
                .iter()
                .find_map(|w| {
                    w.clone()
                        .downcast::<adw::ActionRow>()
                        .ok()
                        .filter(|r| r.title() == "Fade When Paused")
                })
                .expect("the fade row");
            let row = row
                .activatable_widget()
                .and_downcast::<gtk::Switch>()
                .expect("its switch");
            assert!(row.is_active());
            assert!(!stored(&ui.settings, KEY_FADE));
            row.set_active(false);
            assert!(!ui.settings.boolean(KEY_FADE));
            ui.settings.set_boolean(KEY_FADE, true).unwrap();
            assert!(row.is_active());
        });
    }

    #[test]
    fn the_scrollback_starts_generous_and_is_written_as_set() {
        crate::ui::on_gtk_thread(|| {
            let (ui, group) = built(Surface::Shell);
            let mut widgets = Vec::new();
            all(group.upcast_ref(), &mut widgets);
            let row = widgets
                .iter()
                .find_map(|w| w.clone().downcast::<gtk::SpinButton>().ok())
                .expect("the scrollback control");
            let key = captions_scrollback::KEY;
            assert_eq!(row.value(), 50_000.0);
            assert!(!stored(&ui.settings, key), "showing it writes nothing");
            row.set_value(120_000.0);
            assert_eq!(ui.settings.int(key), 120_000);
            row.set_value(9_000_000.0);
            assert_eq!(ui.settings.int(key), 500_000, "there is a limit");
        });
    }

    #[test]
    fn dragging_the_slider_writes_once_it_rests_not_on_every_step() {
        crate::ui::on_gtk_thread(|| {
            let (ui, group) = built(Surface::Shell);
            let (_, opacity, ..) = controls(&group);
            let writes = Rc::new(Cell::new(0));
            ui.settings.connect_changed(Some(KEY_OPACITY), {
                let writes = Rc::clone(&writes);
                move |_, _| writes.set(writes.get() + 1)
            });
            for value in (30..=90).rev() {
                opacity.set_value(f64::from(value));
            }
            assert_eq!(writes.get(), 0, "nothing while the drag goes on");
            assert!(!stored(&ui.settings, KEY_OPACITY));
            spin_until(|| writes.get() > 0);
            assert_eq!(ui.settings.int(KEY_OPACITY), 30);
            assert_eq!(writes.get(), 1);
        });
    }

    #[test]
    fn closing_the_window_inside_the_rest_still_writes_the_last_value() {
        crate::ui::on_gtk_thread(|| {
            let (ui, group) = built(Surface::Shell);
            let (_, opacity, ..) = controls(&group);
            opacity.set_value(40.0);
            assert!(!stored(&ui.settings, KEY_OPACITY));
            #[expect(
                unsafe_code,
                reason = "trigger GTK widget dispose in test to verify flush-on-close"
            )]
            // SAFETY: test owns the widget exclusively and does not use it after dispose.
            unsafe {
                group.run_dispose();
            };
            assert_eq!(ui.settings.int(KEY_OPACITY), 40);
        });
    }

    #[test]
    fn reset_puts_the_built_in_look_back_and_a_change_made_elsewhere_shows() {
        crate::ui::on_gtk_thread(|| {
            let (ui, group) = built(Surface::Shell);
            let (font, opacity, tint, reset) = controls(&group);
            ui.settings.set_string(KEY_FONT, "Serif Bold 20").unwrap();
            ui.settings.set_int(KEY_OPACITY, 20).unwrap();
            ui.settings.set_string(KEY_TINT, "#102030").unwrap();
            assert_eq!(font.font_desc().unwrap().to_string(), "Serif Bold 20");
            assert_eq!(opacity.value(), 20.0);
            assert_eq!(tint.rgba().to_str(), "rgb(16,32,48)");
            assert!(reset.is_sensitive());

            reset.emit_clicked();
            for key in [KEY_FONT, KEY_OPACITY, KEY_TINT] {
                assert!(!stored(&ui.settings, key), "{key}");
            }
            assert_eq!(font.font_desc().unwrap().to_string(), DEFAULT_FONT);
            assert_eq!(opacity.value(), 100.0);
            assert!(!reset.is_sensitive());
            assert!(
                !stored(&ui.settings, KEY_OPACITY),
                "showing it is not a write"
            );
        });
    }

    #[test]
    fn a_store_from_before_the_keys_gets_no_group_and_no_crash() {
        crate::ui::on_gtk_thread(|| {
            let dir = std::env::temp_dir().join(format!("myna-old-schema-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let mut xml = std::fs::read_to_string(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../data/glib-2.0/schemas/com.canonical.Myna.Dictation.gschema.xml"),
            )
            .unwrap();
            for key in [KEY_FONT, KEY_OPACITY, KEY_TINT] {
                let start = xml.find(&format!("<key name=\"{key}\"")).unwrap();
                let end =
                    start + xml.get(start..).unwrap().find("</key>").unwrap() + "</key>".len();
                xml.replace_range(start..end, "");
            }
            std::fs::write(dir.join("old.gschema.xml"), xml).unwrap();
            assert!(
                std::process::Command::new("glib-compile-schemas")
                    .arg(&dir)
                    .status()
                    .unwrap()
                    .success()
            );
            let schema = gio::SettingsSchemaSource::from_directory(&dir, None, false)
                .unwrap()
                .lookup(myna_settings::settings::SCHEMA_ID, true)
                .unwrap();
            let old = gio::Settings::new_full(
                &schema,
                Some(&gio::functions::memory_settings_backend_new()),
                None,
            );
            assert!(!available(&old));
            assert!(available(&settings()));
        });
    }

    #[test]
    fn the_group_names_its_controls_for_assistive_technology() {
        crate::ui::on_gtk_thread(|| {
            let (_ui, group) = built(Surface::Shell);
            let mut widgets = Vec::new();
            all(group.upcast_ref(), &mut widgets);
            let titles: Vec<String> = widgets
                .iter()
                .filter_map(|w| {
                    w.downcast_ref::<gtk::Label>()
                        .map(|l| l.label().to_string())
                })
                .collect();
            for want in [
                "Font",
                "Background Opacity",
                "Background Tint",
                "Reset Appearance",
            ] {
                assert!(titles.contains(&want.to_owned()), "{want} in {titles:?}");
            }
            assert_eq!(group.title(), "Appearance");
        });
    }
}
